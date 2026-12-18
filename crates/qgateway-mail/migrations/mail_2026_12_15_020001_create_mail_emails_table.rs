use laravel::db::Transaction;

/// One Email per row: a message received for an Address (GLOSSARY.md).
///
/// The Address is written on each row and is not a table of its own, so
/// no Address is ever "kept": a Program reads Email by the string it
/// kept. `sanitized_html` is C10's output, never the HTML as it arrived.
/// `codes_json` and `links_json` hold the ranked candidates.
pub async fn migrate(tx: &mut Transaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("mail_emails", |table| {
            table.id();
            table.text("address").index();
            table.text("domain").index();
            table.text("sender");
            table.text("subject");
            table.text("text_body");
            table.text("sanitized_html").nullable();
            table.text("attachments_json");
            table.text("codes_json");
            table.text("links_json");
            table.string("received_at");
            table.timestamps();
        })
        .await
}
