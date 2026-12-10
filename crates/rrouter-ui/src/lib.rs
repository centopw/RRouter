pub struct Asset {
    pub path: &'static str,
    pub bytes: &'static [u8],
    pub content_type: &'static str,
    pub hashed: bool,
}

include!(concat!(env!("OUT_DIR"), "/assets.rs"));

pub fn is_built() -> bool {
    index().is_some()
}

pub fn get(path: &str) -> Option<&'static Asset> {
    let trimmed = path.trim_start_matches('/');
    let index = ASSETS
        .binary_search_by_key(&trimmed, |asset| asset.path)
        .ok()?;
    Some(&ASSETS[index])
}

pub fn index() -> Option<&'static Asset> {
    get("index.html")
}
