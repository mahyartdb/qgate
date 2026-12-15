//! The boot checks (DESIGN.md §2): every page the registry names exists
//! in the built page set; every Command path the registry names is in
//! `route:list`; every migration filename is unique across crates.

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
    for page in app::capabilities::PAGES {
        let route_list = app.command("route:list").await;
        route_list.assert_successful();
        route_list.assert_output_contains(page.api_prefix);
    }
}

/// Every migration filename is unique across crates: the migrations
/// table is keyed on the bare filename, and a duplicate never runs.
#[test]
fn every_migration_filename_is_unique() {
    let mut names: Vec<String> = std::fs::read_dir("database/migrations")
        .expect("the migrations folder is there")
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();

    let duplicates: Vec<&[String]> = names.windows(2).filter(|pair| pair[0] == pair[1]).collect();
    assert!(duplicates.is_empty(), "two migrations share a filename: {duplicates:?}");
}
