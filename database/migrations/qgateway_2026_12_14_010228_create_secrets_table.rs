use laravel::db::Transaction;

/// The vault's table (DESIGN.md §7 and §10). One row of kind `data_key`
/// holds the data key sealed with the Owner's Password, beside the salt
/// and cost it was derived with. Rows of other kinds are Credentials,
/// each sealed with the data key.
///
/// Nothing in this table is ever the Password or the data key in the
/// clear. The `sealed` column is ciphertext.
///
/// There is one Owner, so there is no owner column: every row is the
/// Owner's.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("secrets", |table| {
            table.id();
            // `data_key` for the one wrapped key, or a Credential's kind.
            // A name is unique within its kind.
            table.string("kind");
            table.string("name");
            // The sealed value: the data key under the derived key, or a
            // Credential under the data key, in the framework's format.
            table.text("sealed");
            // Only the `data_key` row uses these: the salt the wrapping
            // key was derived with, and the Argon2 cost it was derived
            // at, as its three numbers. A row still opens after the cost
            // is raised, because it carries the cost it was sealed under.
            // The Argon2 crate's text form for its cost needs a feature
            // Qgateway does not enable, so the numbers are stored as
            // numbers: nothing to parse, nothing to fail.
            table.binary("salt").nullable();
            table.big_integer("m_cost").nullable();
            table.big_integer("t_cost").nullable();
            table.big_integer("p_cost").nullable();
            table.unique(["kind", "name"]);
            table.timestamps();
        })
        .await
}
