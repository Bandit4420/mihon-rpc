use std::time::Duration;

use anyhow::Result;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::util::BoundedCache;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MangaMetadata {
    pub author: Option<String>,
    pub cover_url: Option<String>,
    pub is_adult: bool,
    pub site_url: Option<String>,
}

/// Lightweight, bounded-memory metadata lookup client (AniList first, MangaDex fallback).
pub struct MetadataResolver {
    enabled: bool,
    http: reqwest::Client,
    cache: BoundedCache<String, Option<MangaMetadata>>,
}

impl MetadataResolver {
    pub fn new(enabled: bool, cache_size: usize, timeout_secs: u64) -> Self {
        let http = reqwest::Client::builder()
            .timeout(Duration::from_secs(timeout_secs.max(2)))
            .user_agent("mihon-rpc/0.1")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            enabled,
            http,
            cache: BoundedCache::new(cache_size),
        }
    }

    pub fn cache_len(&self) -> usize {
        self.cache.len()
    }

    pub async fn resolve(&mut self, title: &str) -> Option<MangaMetadata> {
        if !self.enabled {
            return None;
        }
        let key = title.trim().to_lowercase();
        if key.is_empty() {
            return None;
        }
        if let Some(cached) = self.cache.get(&key) {
            return cached;
        }

        let found = match self.fetch_anilist(title).await {
            Ok(Some(mut meta)) => {
                if meta.author.is_none() || meta.cover_url.is_none() {
                    if let Ok(Some(md)) = self.fetch_mangadex(title).await {
                        if meta.author.is_none() {
                            meta.author = md.author;
                        }
                        if meta.cover_url.is_none() {
                            meta.cover_url = md.cover_url;
                        }
                        meta.is_adult |= md.is_adult;
                    }
                }
                Some(meta)
            }
            Ok(None) | Err(_) => self.fetch_mangadex(title).await.ok().flatten(),
        };

        self.cache.insert(key, found.clone());
        found
    }

    async fn fetch_anilist(&self, title: &str) -> Result<Option<MangaMetadata>> {
        let query = r#"
            query ($search: String) {
                Media(search: $search, type: MANGA, sort: SEARCH_MATCH) {
                    isAdult
                    siteUrl
                    coverImage { large medium }
                    staff(perPage: 15) {
                        edges {
                            role
                            node { name { full } }
                        }
                    }
                }
            }
        "#;
        let body = json!({
            "query": query,
            "variables": { "search": title.trim() }
        });

        let resp = self
            .http
            .post("https://graphql.anilist.co")
            .json(&body)
            .send()
            .await?;
        if !resp.status().is_success() {
            return Ok(None);
        }
        let parsed: AniListResponse = resp.json().await?;
        let Some(media) = parsed.data.and_then(|d| d.media) else {
            return Ok(None);
        };

        let cover_url = media
            .cover_image
            .and_then(|c| c.large.or(c.medium));

        let author = media.staff.and_then(|s| {
            let mut art_only = None;
            for edge in s.edges {
                let role = edge.role.unwrap_or_default().to_lowercase();
                let name = edge.node.and_then(|n| n.name).and_then(|n| n.full);
                if let Some(name) = name {
                    if role.contains("story") && role.contains("art") {
                        return Some(name);
                    }
                    if role.contains("story")
                        || role.contains("author")
                        || role.contains("original creator")
                    {
                        return Some(name);
                    }
                    if role.contains("art") && art_only.is_none() {
                        art_only = Some(name);
                    }
                }
            }
            art_only
        });

        Ok(Some(MangaMetadata {
            author,
            cover_url,
            is_adult: media.is_adult.unwrap_or(false),
            site_url: media.site_url,
        }))
    }

    async fn fetch_mangadex(&self, title: &str) -> Result<Option<MangaMetadata>> {
        let resp = self
            .http
            .get("https://api.mangadex.org/manga")
            .query(&[
                ("title", title.trim()),
                ("limit", "1"),
                ("includes[]", "cover_art"),
                ("includes[]", "author"),
            ])
            .send()
            .await?;
        if !resp.status().is_success() {
            return Ok(None);
        }
        let parsed: MangaDexListResponse = resp.json().await?;
        let Some(manga) = parsed.data.into_iter().next() else {
            return Ok(None);
        };

        let rating = manga
            .attributes
            .as_ref()
            .and_then(|a| a.content_rating.as_deref())
            .unwrap_or("");
        let is_adult = matches!(rating, "erotica" | "pornographic");

        let mut author = None;
        let mut cover_file = None;
        for rel in manga.relationships {
            match rel.rel_type.as_str() {
                "author" if author.is_none() => {
                    author = rel.attributes.and_then(|a| a.name);
                }
                "cover_art" if cover_file.is_none() => {
                    cover_file = rel.attributes.and_then(|a| a.file_name);
                }
                _ => {}
            }
        }
        let cover_url = cover_file
            .map(|file| format!("https://uploads.mangadex.org/covers/{}/{file}.256.jpg", manga.id));

        Ok(Some(MangaMetadata {
            author,
            cover_url,
            is_adult,
            site_url: Some(format!("https://mangadex.org/title/{}", manga.id)),
        }))
    }
}

#[derive(Deserialize)]
struct AniListResponse {
    data: Option<AniListData>,
}

#[derive(Deserialize)]
struct AniListData {
    #[serde(rename = "Media")]
    media: Option<AniListMedia>,
}

#[derive(Deserialize)]
struct AniListMedia {
    #[serde(rename = "isAdult")]
    is_adult: Option<bool>,
    #[serde(rename = "siteUrl")]
    site_url: Option<String>,
    #[serde(rename = "coverImage")]
    cover_image: Option<AniListCover>,
    staff: Option<AniListStaff>,
}

#[derive(Deserialize)]
struct AniListCover {
    large: Option<String>,
    medium: Option<String>,
}

#[derive(Deserialize)]
struct AniListStaff {
    edges: Vec<AniListStaffEdge>,
}

#[derive(Deserialize)]
struct AniListStaffEdge {
    role: Option<String>,
    node: Option<AniListStaffNode>,
}

#[derive(Deserialize)]
struct AniListStaffNode {
    name: Option<AniListStaffName>,
}

#[derive(Deserialize)]
struct AniListStaffName {
    full: Option<String>,
}

#[derive(Deserialize)]
struct MangaDexListResponse {
    #[serde(default)]
    data: Vec<MangaDexManga>,
}

#[derive(Deserialize)]
struct MangaDexManga {
    id: String,
    attributes: Option<MangaDexMangaAttrs>,
    #[serde(default)]
    relationships: Vec<MangaDexRel>,
}

#[derive(Deserialize)]
struct MangaDexMangaAttrs {
    #[serde(rename = "contentRating")]
    content_rating: Option<String>,
}

#[derive(Deserialize)]
struct MangaDexRel {
    #[serde(rename = "type")]
    rel_type: String,
    attributes: Option<MangaDexRelAttrs>,
}

#[derive(Deserialize)]
struct MangaDexRelAttrs {
    name: Option<String>,
    #[serde(rename = "fileName")]
    file_name: Option<String>,
}
