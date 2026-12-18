//! The boot checks (DESIGN.md §2, §10): every page the registry names
//! exists in the built page set; every Command path the registry names
//! is in `route:list`; every migration filename is unique across ALL
//! crates in the workspace.

use laravel::testing::prelude::*;

/// The built page set, from the manifest Vite wrote.
fn built_pages() -> Vec<String> {
    let manifest = std::fs::read_to_string("public/build/manifest.json")
        .expect("the frontend is built: run `npm run build` first");
    let manifest: serde_json::Value = serde_json::from_str(&manifest).unwrap();

    manifest
        .as_object()
        .expect("the manifest is an object")
        .keys()
        .filter_map(|key| {
            // Page keys are the component paths, like
            // `resources/js/pages/Identity/Index.svelte`.
            key.strip_prefix("resources/js/pages/")
                .map(|rest| rest.trim_end_matches(".svelte").to_owned())
        })
        .collect()
}

/// Every page the registry names exists in the built page set, so a
/// Capability the Menu advertises is never a blank page.
#[test]
fn every_registry_page_is_in_the_built_page_set() {
    let built = built_pages();

    for page in app::capabilities::PAGES {
        assert!(
            built.contains(&page.page.to_owned()),
            "the registry names page `{}`, but the built set holds only {built:?}",
            page.page
        );
    }
}

/// Every Command path the registry names is in `route:list`, so a
/// Capability the terminal offers is never a dead word.
#[laravel::test]
async fn every_registry_request_is_in_route_list(app: Application) {
    let route_list = app.command("route:list").await;
    route_list.assert_successful();

    for page in app::capabilities::PAGES {
        route_list.assert_output_contains(page.api_prefix);
    }
}

/// Every migration filename is unique across ALL crates: the migrations
/// table is keyed on the bare filename, and a duplicate never runs.
#[test]
fn every_migration_filename_is_unique() {
    let dirs = [
        "database/migrations",
        "crates/qgateway-llm/migrations",
        "crates/qgateway-mail/migrations",
        "crates/qgateway-proxy/migrations",
        "crates/qgateway-relay/migrations",
    ];

    let mut entries: Vec<(String, String)> = Vec::new();
    for dir in dirs {
        for entry in std::fs::read_dir(dir).unwrap_or_else(|e| panic!("missing migration dir {dir}: {e}")) {
            let entry = entry.unwrap();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.ends_with(".rs") {
                entries.push((name, dir.to_owned()));
            }
        }
    }

    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let mut seen = std::collections::HashMap::new();
    let mut duplicates = Vec::new();
    for (name, dir) in &entries {
        if let Some(prev_dir) = seen.insert(name.as_str(), dir.as_str()) {
            duplicates.push(format!("{name} (in {prev_dir} and {dir})"));
        }
    }

    assert!(
        duplicates.is_empty(),
        "duplicate migration filenames across crates: {duplicates:?}"
    );
}
