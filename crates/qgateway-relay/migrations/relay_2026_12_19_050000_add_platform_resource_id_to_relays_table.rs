use laravel::db::Transaction;

/// The platform's own id for a deployed Relay, when removal needs it
/// (GLOSSARY.md, Relay).
///
/// A Vercel deployment is removed by id and a Cloudflare Worker by name,
/// so the column is nullable and stays empty for Cloudflare. It is never
/// a secret: it names a resource on the platform and nothing more.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .alter("relays", |table| {
            table.text("platform_resource_id").nullable();
        })
        .await
}
