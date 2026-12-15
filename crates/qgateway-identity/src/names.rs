//! The name pools. Compiled in on purpose: no network, no file to read,
//! and the same pool answers on every machine.

/// First names. Plain, common, English — the signups these feed are
/// throwaway by design (PRODUCT.md: "Phone, web, languages other than
/// English" is later).
pub const FIRST: &[&str] = &[
    "Ada", "Bree", "Cleo", "Dane", "Eli", "Fern", "Gus", "Hana", "Iris", "Jonas", "Kira", "Lev", "Mira", "Noel",
    "Odette", "Pax", "Quinn", "Rhea", "Sage", "Tomas", "Uma", "Vera", "Wren", "Xan", "Yara", "Zev",
];

/// Last names, paired with the firsts.
pub const LAST: &[&str] = &[
    "Alcott",
    "Bishop",
    "Calder",
    "Doyle",
    "Ellery",
    "Farrow",
    "Garner",
    "Hale",
    "Ibarra",
    "Jarvis",
    "Keats",
    "Lowell",
    "Mercer",
    "Nolan",
    "Oakes",
    "Pryor",
    "Quill",
    "Rhodes",
    "Sable",
    "Thorne",
    "Underwood",
    "Vance",
    "Whitaker",
    "Yarrow",
];
