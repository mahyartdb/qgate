//! The generator's own tests, against no database: the crate's own
//! temporary nothing (DESIGN.md §11, package tests).

use qgateway_identity::{GenerateIdentity, names};

#[tokio::test]
async fn a_generated_identity_has_all_four_parts() {
    let identity = GenerateIdentity::run()
        .await
        .expect("generation is pure CPU and randomness");

    assert!(!identity.first_name.is_empty());
    assert!(!identity.last_name.is_empty());
    assert!(!identity.username.is_empty());
    assert!(!identity.password.is_empty());
}

#[tokio::test]
async fn the_names_come_from_the_pools() {
    let identity = GenerateIdentity::run().await.unwrap();

    assert!(
        names::FIRST.contains(&identity.first_name.as_str()),
        "`{}` is not a first name the pool holds",
        identity.first_name
    );
    assert!(
        names::LAST.contains(&identity.last_name.as_str()),
        "`{}` is not a last name the pool holds",
        identity.last_name
    );
}

#[tokio::test]
async fn two_runs_differ() {
    let one = GenerateIdentity::run().await.unwrap();
    let two = GenerateIdentity::run().await.unwrap();

    assert_ne!(
        one.username, two.username,
        "two runs made the same username: the number is not in the name"
    );
}

#[tokio::test]
async fn the_password_is_twenty_chars_of_the_framework_s_alphabet() {
    let identity = GenerateIdentity::run().await.unwrap();

    assert_eq!(identity.password.len(), 20);
    assert!(
        identity.password.chars().all(|c| c.is_ascii_graphic()),
        "the password carries a character `str::password` does not draw"
    );
}

#[test]
fn the_value_round_trips_through_json() {
    let identity = GenerateIdentity::run();
    let identity = tokio::runtime::Runtime::new().unwrap().block_on(identity).unwrap();

    let json = serde_json::to_string(&identity).unwrap();
    let back: qgateway_identity::Identity = serde_json::from_str(&json).unwrap();

    assert_eq!(back.username, identity.username);
    assert_eq!(back.password, identity.password);
}
