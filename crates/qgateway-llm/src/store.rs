//! Database persistence for `llm_endpoints`, `llm_models`, `llm_keys`,
//! `llm_requests` and `llm_failovers` (DESIGN.md §10).
//!
//! None of these functions or tables ever store prompts, answers, request or
//! response bodies, or plaintext Credentials / LLM Keys.

use laravel::db;
use laravel::time::{Timestamp, ToSpan};
use serde::{Deserialize, Serialize};

use crate::convert::Shape;
use crate::keys::GeneratedKey;
use crate::naming::sanitize_levels;
use crate::seam::SealedSecret;

/// Looked-up Endpoint row together with its sealed Credential for upstream dispatch.
pub struct EndpointWithSecret {
    pub record: EndpointRecord,
    pub credential_sealed: Option<String>,
    pub credential_last4: Option<String>,
}

/// A persisted Endpoint row joined with its Models.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndpointRecord {
    pub id: i64,
    pub name: String,
    pub base_url: String,
    pub shape: Shape,
    pub credential_last4: Option<String>,
    pub owner_owned: bool,
    pub client_namespace: Option<String>,
    pub exit_name: Option<String>,
    pub enabled: bool,
    pub models: Vec<ModelRecord>,
}

/// A persisted Model row belonging to an Endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelRecord {
    pub id: i64,
    pub endpoint_id: i64,
    pub model_id: String,
    pub levels: Vec<String>,
    pub enabled: bool,
}

/// A persisted LLM Key row. Never holds plaintext key material.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LlmKeyRecord {
    pub id: i64,
    pub name: String,
    pub prefix: String,
    pub allowed_models: Option<Vec<String>>,
    pub expires_at: Option<i64>,
    pub disabled: bool,
}

/// A persisted traffic log row from `llm_requests`. Never holds prompts,
/// answers, bodies, or secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrafficRecord {
    pub id: i64,
    pub key_prefix: String,
    pub model: String,
    pub endpoint: String,
    pub status_code: i32,
    pub outcome: String,
    pub input_tokens: Option<i64>,
    pub output_tokens: Option<i64>,
    pub duration_ms: i64,
    pub created_at: String,
}

/// Input for creating an Endpoint and its initial Models.
#[derive(Debug, Clone)]
pub struct NewEndpoint {
    pub name: String,
    pub base_url: String,
    pub shape: Shape,
    pub credential: Option<SealedSecret>,
    pub owner_owned: bool,
    pub client_namespace: Option<String>,
    pub exit_name: Option<String>,
    pub enabled: bool,
    pub models: Vec<NewModel>,
}

/// Input for attaching a Model to an Endpoint.
#[derive(Debug, Clone)]
pub struct NewModel {
    pub model_id: String,
    pub levels: Vec<String>,
    pub enabled: bool,
}

/// Input for creating a new LLM Key.
#[derive(Debug, Clone)]
pub struct NewLlmKey {
    pub name: String,
    pub generated: GeneratedKey,
    pub allowed_models: Option<Vec<String>>,
    pub expires_at: Option<Timestamp>,
}

/// Insert an Endpoint and its Models in one transaction, returning its id.
pub async fn create_endpoint(input: NewEndpoint) -> laravel::Result<i64> {
    let now = laravel::now();
    let name = input.name;
    let base_url = input.base_url;
    let shape = input.shape.as_str();
    let sealed_ct = input.credential.as_ref().map(|s| s.ciphertext.as_str());
    let cred_last4 = input.credential.as_ref().map(|s| s.last4.as_str());
    let owner_owned = input.owner_owned;
    let client_ns = input.client_namespace.as_deref();
    let exit_name = input.exit_name.as_deref();
    let enabled = input.enabled;

    db::transaction(async |tx| {
        let endpoint_id = db::query!(
            tx,
            "INSERT INTO llm_endpoints \
             (name, base_url, shape, credential_sealed, credential_last4, owner_owned, client_namespace, exit_name, enabled, created_at, updated_at) \
             VALUES ({name}, {base_url}, {shape}, {sealed_ct}, {cred_last4}, {owner_owned}, {client_ns}, {exit_name}, {enabled}, {now}, {now}) \
             RETURNING id"
        )
        .insert_returning_id()
        .await?
        .ok_or_else(|| laravel::Error::msg("inserting llm_endpoints returned no id"))?;

        for model in input.models {
            let model_id = model.model_id;
            let levels_json = serde_json::to_string(&sanitize_levels(&model.levels))
                .map_err(|error| laravel::Error::msg(format!("serializing levels failed: {error}")))?;
            let model_enabled = model.enabled;
            db::query!(
                tx,
                "INSERT INTO llm_models (endpoint_id, model_id, levels_json, enabled, created_at, updated_at) \
                 VALUES ({endpoint_id}, {model_id}, {levels_json}, {model_enabled}, {now}, {now})"
            )
            .statement()
            .await?;
        }

        Ok(endpoint_id)
    })
    .await
}

/// List all Endpoints together with their Models, ordered by name.
pub async fn list_endpoints() -> laravel::Result<Vec<EndpointRecord>> {
    let ep_rows = db::query!(
        "SELECT id, name, base_url, shape, credential_last4, owner_owned, client_namespace, exit_name, enabled \
         FROM llm_endpoints ORDER BY name ASC"
    )
    .select()
    .await?;

    let model_rows = db::query!(
        "SELECT id, endpoint_id, model_id, levels_json, enabled \
         FROM llm_models ORDER BY model_id ASC"
    )
    .select()
    .await?;

    let mut all_models: Vec<ModelRecord> = Vec::with_capacity(model_rows.len());
    for row in model_rows {
        let levels_json: String = row.try_get("levels_json")?;
        let levels: Vec<String> = serde_json::from_str(&levels_json).unwrap_or_default();
        all_models.push(ModelRecord {
            id: row.try_get("id")?,
            endpoint_id: row.try_get("endpoint_id")?,
            model_id: row.try_get("model_id")?,
            levels,
            enabled: row.try_get("enabled")?,
        });
    }

    let mut endpoints = Vec::with_capacity(ep_rows.len());
    for row in ep_rows {
        let id: i64 = row.try_get("id")?;
        let shape_raw: String = row.try_get("shape")?;
        let shape = Shape::parse(&shape_raw)
            .ok_or_else(|| laravel::Error::msg(format!("unknown shape `{shape_raw}` in llm_endpoints")))?;
        let models = all_models.iter().filter(|m| m.endpoint_id == id).cloned().collect();

        endpoints.push(EndpointRecord {
            id,
            name: row.try_get("name")?,
            base_url: row.try_get("base_url")?,
            shape,
            credential_last4: row.try_get("credential_last4")?,
            owner_owned: row.try_get("owner_owned")?,
            client_namespace: row.try_get("client_namespace")?,
            exit_name: row.try_get("exit_name")?,
            enabled: row.try_get("enabled")?,
            models,
        });
    }

    Ok(endpoints)
}

/// Look up an Endpoint by its unique `name`, including its sealed Credential for upstream dispatch.
pub async fn find_endpoint_by_name(name: &str) -> laravel::Result<Option<EndpointWithSecret>> {
    let row = db::query!(
        "SELECT id, name, base_url, shape, credential_sealed, credential_last4, owner_owned, client_namespace, exit_name, enabled \
         FROM llm_endpoints WHERE name = {name} LIMIT 1"
    )
    .select_one()
    .await?;

    let Some(row) = row else {
        return Ok(None);
    };

    let id: i64 = row.try_get("id")?;
    hydrate_endpoint(row, id).await
}

/// Look up an Endpoint by its primary key `id`, including its sealed Credential for upstream dispatch.
pub async fn find_endpoint_by_id(id: i64) -> laravel::Result<Option<EndpointWithSecret>> {
    let row = db::query!(
        "SELECT id, name, base_url, shape, credential_sealed, credential_last4, owner_owned, client_namespace, exit_name, enabled \
         FROM llm_endpoints WHERE id = {id} LIMIT 1"
    )
    .select_one()
    .await?;

    let Some(row) = row else {
        return Ok(None);
    };

    hydrate_endpoint(row, id).await
}

async fn hydrate_endpoint(row: laravel::db::Row, id: i64) -> laravel::Result<Option<EndpointWithSecret>> {
    let shape_raw: String = row.try_get("shape")?;
    let shape = Shape::parse(&shape_raw)
        .ok_or_else(|| laravel::Error::msg(format!("unknown shape `{shape_raw}` in llm_endpoints")))?;

    let model_rows = db::query!(
        "SELECT id, endpoint_id, model_id, levels_json, enabled \
         FROM llm_models WHERE endpoint_id = {id} ORDER BY model_id ASC"
    )
    .select()
    .await?;

    let mut models = Vec::with_capacity(model_rows.len());
    for mrow in model_rows {
        let levels_json: String = mrow.try_get("levels_json")?;
        let levels: Vec<String> = serde_json::from_str(&levels_json).unwrap_or_default();
        models.push(ModelRecord {
            id: mrow.try_get("id")?,
            endpoint_id: mrow.try_get("endpoint_id")?,
            model_id: mrow.try_get("model_id")?,
            levels,
            enabled: mrow.try_get("enabled")?,
        });
    }

    let sealed: Option<String> = row.try_get("credential_sealed")?;
    let last4: Option<String> = row.try_get("credential_last4")?;

    Ok(Some(EndpointWithSecret {
        record: EndpointRecord {
            id,
            name: row.try_get("name")?,
            base_url: row.try_get("base_url")?,
            shape,
            credential_last4: last4.clone(),
            owner_owned: row.try_get("owner_owned")?,
            client_namespace: row.try_get("client_namespace")?,
            exit_name: row.try_get("exit_name")?,
            enabled: row.try_get("enabled")?,
            models,
        },
        credential_sealed: sealed,
        credential_last4: last4,
    }))
}

/// Delete an Endpoint by name (cascading its `llm_models` rows, and removing
/// it from every failover list). Returns `true` if deleted.
pub async fn delete_endpoint(name: &str) -> laravel::Result<bool> {
    let removed = db::transaction(async |tx| {
        let affected = db::query!(tx, "DELETE FROM llm_endpoints WHERE name = {name}")
            .delete()
            .await?;
        if affected == 0 {
            return Ok(false);
        }
        db::query!(
            tx,
            "DELETE FROM llm_failovers WHERE endpoint_id NOT IN (SELECT id FROM llm_endpoints)"
        )
        .delete()
        .await?;
        Ok(true)
    })
    .await?;
    Ok(removed)
}

/// Persist a newly generated LLM Key (hash and display prefix only).
pub async fn create_key(input: NewLlmKey) -> laravel::Result<LlmKeyRecord> {
    let now = laravel::now();
    let name = input.name;
    let prefix = input.generated.display_prefix;
    let key_hash = input.generated.key_hash;
    let allowed_json = input
        .allowed_models
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|error| laravel::Error::msg(format!("serializing allowed_models failed: {error}")))?;
    let allowed_db = allowed_json.as_deref();
    let expires_ts = input.expires_at;
    let expires_unix = expires_ts.map(|t| t.as_second());
    let disabled = false;

    let id = db::query!(
        "INSERT INTO llm_keys (name, prefix, key_hash, allowed_models_json, expires_at, disabled, created_at, updated_at) \
         VALUES ({name}, {prefix}, {key_hash}, {allowed_db}, {expires_ts}, {disabled}, {now}, {now}) \
         RETURNING id"
    )
    .insert_returning_id()
    .await?
    .ok_or_else(|| laravel::Error::msg("inserting llm_keys returned no id"))?;

    Ok(LlmKeyRecord {
        id,
        name,
        prefix,
        allowed_models: input.allowed_models,
        expires_at: expires_unix,
        disabled,
    })
}

/// List all LLM Keys (metadata only; never plaintext).
pub async fn list_keys() -> laravel::Result<Vec<LlmKeyRecord>> {
    let rows = db::query!(
        "SELECT id, name, prefix, allowed_models_json, expires_at, disabled \
         FROM llm_keys ORDER BY id ASC"
    )
    .select()
    .await?;

    let mut records = Vec::with_capacity(rows.len());
    for row in rows {
        let allowed_json: Option<String> = row.try_get("allowed_models_json")?;
        let allowed_models = allowed_json
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Vec<String>>(raw).ok());
        let expires_at: Option<Timestamp> = row.try_get("expires_at")?;

        records.push(LlmKeyRecord {
            id: row.try_get("id")?,
            name: row.try_get("name")?,
            prefix: row.try_get("prefix")?,
            allowed_models,
            expires_at: expires_at.map(|t| t.as_second()),
            disabled: row.try_get("disabled")?,
        });
    }

    Ok(records)
}

/// Row used during `/v1/*` key verification.
#[derive(Debug, Clone)]
pub struct StoredKeyAuth {
    pub id: i64,
    pub prefix: String,
    pub key_hash: String,
    pub allowed_models: Option<Vec<String>>,
    pub expires_at: Option<i64>,
    pub disabled: bool,
}

/// Load all LLM Key auth rows so verification can compare every row in constant time.
pub async fn list_key_auth_rows() -> laravel::Result<Vec<StoredKeyAuth>> {
    let rows = db::query!(
        "SELECT id, prefix, key_hash, allowed_models_json, expires_at, disabled \
         FROM llm_keys ORDER BY id ASC"
    )
    .select()
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let allowed_json: Option<String> = row.try_get("allowed_models_json")?;
        let allowed_models = allowed_json
            .as_deref()
            .and_then(|raw| serde_json::from_str::<Vec<String>>(raw).ok());
        let expires_at: Option<Timestamp> = row.try_get("expires_at")?;

        out.push(StoredKeyAuth {
            id: row.try_get("id")?,
            prefix: row.try_get("prefix")?,
            key_hash: row.try_get("key_hash")?,
            allowed_models,
            expires_at: expires_at.map(|t| t.as_second()),
            disabled: row.try_get("disabled")?,
        });
    }

    Ok(out)
}

/// Mark an LLM Key as disabled. Returns `true` if a row was updated.
pub async fn set_key_disabled(id: i64, disabled: bool) -> laravel::Result<bool> {
    let now = laravel::now();
    let affected = db::query!("UPDATE llm_keys SET disabled = {disabled}, updated_at = {now} WHERE id = {id}")
        .update()
        .await?;
    Ok(affected > 0)
}

/// Delete an LLM Key by id, and the failover list that belonged to it.
/// Returns `true` if a row was deleted.
pub async fn delete_key(id: i64) -> laravel::Result<bool> {
    let removed = db::transaction(async |tx| {
        let affected = db::query!(tx, "DELETE FROM llm_keys WHERE id = {id}").delete().await?;
        if affected == 0 {
            return Ok(false);
        }
        db::query!(tx, "DELETE FROM llm_failovers WHERE key_id = {id}")
            .delete()
            .await?;
        Ok(true)
    })
    .await?;
    Ok(removed)
}

/// Record one `/v1/*` request in `llm_requests`. Never stores prompts, answers,
/// bodies, or secrets.
#[allow(clippy::too_many_arguments)]
pub async fn record_request(
    key_prefix: &str,
    model: &str,
    endpoint: &str,
    status_code: i32,
    outcome: &str,
    input_tokens: Option<i64>,
    output_tokens: Option<i64>,
    duration_ms: i64,
) -> laravel::Result<()> {
    let now = laravel::now();
    db::query!(
        "INSERT INTO llm_requests \
         (key_prefix, model, endpoint, status_code, outcome, input_tokens, output_tokens, duration_ms, created_at) \
         VALUES ({key_prefix}, {model}, {endpoint}, {status_code}, {outcome}, {input_tokens}, {output_tokens}, {duration_ms}, {now})"
    )
    .statement()
    .await?;
    Ok(())
}

/// Query recent `llm_requests` rows, newest first.
pub async fn list_requests(limit: i64) -> laravel::Result<Vec<TrafficRecord>> {
    let clamped = limit.clamp(1, 500);
    let rows = db::query!(
        "SELECT id, key_prefix, model, endpoint, status_code, outcome, input_tokens, output_tokens, duration_ms, created_at \
         FROM llm_requests ORDER BY id DESC LIMIT {clamped}"
    )
    .select()
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let status_i64: i64 = row.try_get("status_code")?;
        let created_at: Timestamp = row.try_get("created_at")?;
        out.push(TrafficRecord {
            id: row.try_get("id")?,
            key_prefix: row.try_get("key_prefix")?,
            model: row.try_get("model")?,
            endpoint: row.try_get("endpoint")?,
            status_code: i32::try_from(status_i64).unwrap_or(0),
            outcome: row.try_get("outcome")?,
            input_tokens: row.try_get("input_tokens")?,
            output_tokens: row.try_get("output_tokens")?,
            duration_ms: row.try_get("duration_ms")?,
            created_at: created_at.to_string(),
        });
    }

    Ok(out)
}

/// One ordered `(endpoint, model, level)` triple in a failover list
/// (DESIGN.md §9). A list belongs to one LLM Key, or to everyone when
/// `key_id` is `None`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FailoverTriple {
    pub id: i64,
    pub key_id: Option<i64>,
    pub position: i64,
    pub endpoint_id: i64,
    pub model_id: String,
    pub level: Option<String>,
}

/// The parts of a [`FailoverTriple`] a caller supplies; the store sets the rest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewFailoverTriple {
    pub endpoint_id: i64,
    pub model_id: String,
    pub level: Option<String>,
}

/// Replace the whole failover list for `key_id` (`None` = the global list)
/// in one transaction. Positions run 1..n in the order given.
pub async fn set_failovers(
    key_id: Option<i64>,
    triples: Vec<NewFailoverTriple>,
) -> laravel::Result<Vec<FailoverTriple>> {
    db::transaction(async |tx| {
        match key_id {
            Some(id) => {
                db::query!(tx, "DELETE FROM llm_failovers WHERE key_id = {id}")
                    .delete()
                    .await?;
            }
            None => {
                db::query!(tx, "DELETE FROM llm_failovers WHERE key_id IS NULL")
                    .delete()
                    .await?;
            }
        }

        let mut created = Vec::with_capacity(triples.len());
        for (index, triple) in triples.into_iter().enumerate() {
            let position = i64::try_from(index + 1).unwrap_or(i64::MAX);
            let endpoint_id = triple.endpoint_id;
            let model_id = triple.model_id;
            let level = triple.level;
            let now = laravel::now();
            let id = db::query!(
                tx,
                "INSERT INTO llm_failovers \
                 (key_id, position, endpoint_id, model_id, level, created_at, updated_at) \
                 VALUES ({key_id}, {position}, {endpoint_id}, {model_id}, {level}, {now}, {now}) \
                 RETURNING id"
            )
            .insert_returning_id()
            .await?
            .ok_or_else(|| laravel::Error::msg("inserting llm_failovers returned no id"))?;

            created.push(FailoverTriple {
                id,
                key_id,
                position,
                endpoint_id,
                model_id,
                level,
            });
        }
        Ok(created)
    })
    .await
}

/// The failover list that applies to `key_id`: its own list when it has one,
/// else the global list (`key_id IS NULL`). Ordered by position.
pub async fn failovers_for(key_id: Option<i64>) -> laravel::Result<Vec<FailoverTriple>> {
    let rows = match key_id {
        Some(key_id) => {
            let own = db::query!(
                "SELECT id, key_id, position, endpoint_id, model_id, level \
                 FROM llm_failovers WHERE key_id = {key_id} ORDER BY position ASC"
            )
            .select()
            .await?;
            if own.is_empty() {
                db::query!(
                    "SELECT id, key_id, position, endpoint_id, model_id, level \
                     FROM llm_failovers WHERE key_id IS NULL ORDER BY position ASC"
                )
                .select()
                .await?
            } else {
                own
            }
        }
        None => {
            db::query!(
                "SELECT id, key_id, position, endpoint_id, model_id, level \
             FROM llm_failovers WHERE key_id IS NULL ORDER BY position ASC"
            )
            .select()
            .await?
        }
    };

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(FailoverTriple {
            id: row.try_get("id")?,
            key_id: row.try_get("key_id")?,
            position: row.try_get("position")?,
            endpoint_id: row.try_get("endpoint_id")?,
            model_id: row.try_get("model_id")?,
            level: row.try_get("level")?,
        });
    }
    Ok(out)
}

/// Delete the failover list for `key_id` (`None` = the global list). Returns
/// `true` when rows were removed.
pub async fn delete_failovers(key_id: Option<i64>) -> laravel::Result<bool> {
    let affected = match key_id {
        Some(key_id) => {
            db::query!("DELETE FROM llm_failovers WHERE key_id = {key_id}")
                .delete()
                .await?
        }
        None => {
            db::query!("DELETE FROM llm_failovers WHERE key_id IS NULL")
                .delete()
                .await?
        }
    };
    Ok(affected > 0)
}

/// Every failover row, grouped by list (global first, then by Key id) and in
/// position order. Each row carries its own `key_id`, so a caller can split
/// the lists without a second query.
pub async fn list_failovers() -> laravel::Result<Vec<FailoverTriple>> {
    let rows = db::query!(
        "SELECT id, key_id, position, endpoint_id, model_id, level \
         FROM llm_failovers ORDER BY key_id ASC NULLS FIRST, position ASC"
    )
    .select()
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(FailoverTriple {
            id: row.try_get("id")?,
            key_id: row.try_get("key_id")?,
            position: row.try_get("position")?,
            endpoint_id: row.try_get("endpoint_id")?,
            model_id: row.try_get("model_id")?,
            level: row.try_get("level")?,
        });
    }
    Ok(out)
}

/// Whether an LLM Key with this id exists.
pub async fn key_exists(id: i64) -> laravel::Result<bool> {
    let row = db::query!("SELECT id FROM llm_keys WHERE id = {id} LIMIT 1")
        .select_one()
        .await?;
    Ok(row.is_some())
}

/// Delete traffic rows from `llm_requests` older than `days` days.
pub async fn prune_traffic(days: i64) -> laravel::Result<u64> {
    let cutoff = laravel::now()
        .timestamp()
        .checked_sub(i64::max(days, 0).seconds())
        .unwrap_or(Timestamp::UNIX_EPOCH);

    let deleted = db::query!("DELETE FROM llm_requests WHERE created_at < {cutoff}")
        .delete()
        .await?;
    Ok(deleted)
}
