//! # `echo-unfurl`
//!
//! Asynchronous `OpenGraph` and `oEmbed` link metadata & thumbnail extractor for
//! **YouTube**, **Instagram**, **TikTok**, and **Twitter/X** cards rendered natively in Echo Chat.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::time::Duration;

use echo_domain::message::LinkPlatform;
use url::Url;

/// Default capacity of the in-memory link unfurl cache.
pub const DEFAULT_UNFURL_CACHE_CAPACITY: usize = 512;

/// Maximum downloaded thumbnail payload size (4 MB) to protect client RAM and disk.
const MAX_THUMBNAIL_BYTES: usize = 4 * 1024 * 1024;

const BROWSER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/128.0.0.0 Safari/537.36";
const SOCIAL_BOT_UA: &str = "facebookexternalhit/1.1 (+http://www.facebook.com/externalhit_uatext.php)";
const DISCORD_BOT_UA: &str = "Mozilla/5.0 (compatible; Discordbot/2.0; +https://discordapp.com)";

/// Unfurled rich social preview card ready for GPU display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnfurledLinkCard {
    /// Original URL detected in the message.
    pub url: String,
    /// Social platform (`YouTube`, `Instagram`, `TikTok`, `TwitterX`, or `GenericWeb`).
    pub platform: LinkPlatform,
    /// Post or video title.
    pub title: String,
    /// Creator or channel name, if available.
    pub author: Option<String>,
    /// Optional downloaded local thumbnail path inside `%LOCALAPPDATA%\EchoChat\cache\unfurl`.
    pub thumbnail_path: Option<PathBuf>,
}

/// Extracts all unique `http://` and `https://` URLs from a message body.
#[must_use]
pub fn extract_urls_from_text(text: &str) -> Vec<String> {
    let mut urls = Vec::new();
    for raw in text.split_whitespace() {
        let trimmed = raw.trim_matches(|c: char| {
            matches!(c, '(' | ')' | '[' | ']' | '<' | '>' | '"' | '\'' | ',' | ';')
        });
        let trimmed = trimmed.trim_end_matches(['.', '!', '?']);
        if (trimmed.starts_with("https://") || trimmed.starts_with("http://"))
            && Url::parse(trimmed).is_ok()
            && !urls.iter().any(|u: &String| u == trimmed)
        {
            urls.push(trimmed.to_owned());
        }
    }
    urls
}

/// Detects the social [`LinkPlatform`] for a raw URL string.
#[must_use]
pub fn detect_platform(raw_url: &str) -> LinkPlatform {
    Url::parse(raw_url).map_or(LinkPlatform::GenericWeb, |u| LinkPlatform::from_url(&u))
}

/// Returns `true` if `raw_url` belongs to YouTube, Instagram, TikTok, or Twitter/X.
#[must_use]
pub fn is_rich_social_platform(raw_url: &str) -> bool {
    matches!(
        detect_platform(raw_url),
        LinkPlatform::YouTube
            | LinkPlatform::Instagram
            | LinkPlatform::TikTok
            | LinkPlatform::TwitterX
    )
}

/// Fetches rich metadata (title, author, and cached thumbnail image) for a social media link.
/// Always falls back cleanly to a branded platform card even if the remote site blocks scraping.
pub async fn unfurl_social_link(raw_url: &str, cache_dir: &Path) -> Option<UnfurledLinkCard> {
    let parsed = Url::parse(raw_url).ok()?;
    let platform = LinkPlatform::from_url(&parsed);
    if !matches!(
        platform,
        LinkPlatform::YouTube
            | LinkPlatform::Instagram
            | LinkPlatform::TikTok
            | LinkPlatform::TwitterX
    ) {
        return None;
    }

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(9))
        .connect_timeout(Duration::from_secs(5))
        .redirect(reqwest::redirect::Policy::limited(6))
        .user_agent(BROWSER_UA)
        .build()
        .ok()?;

    let (title, author, thumb_url) = match platform {
        LinkPlatform::YouTube => fetch_youtube_meta(&client, &parsed, raw_url).await,
        LinkPlatform::TikTok => fetch_tiktok_meta(&client, raw_url).await,
        LinkPlatform::TwitterX => fetch_twitter_meta(&client, &parsed, raw_url).await,
        LinkPlatform::Instagram => fetch_instagram_meta(&client, raw_url).await,
        LinkPlatform::GenericWeb => return None,
    };

    let thumbnail_path = if let Some(t_url) = thumb_url {
        download_thumbnail_cached(&client, &t_url, cache_dir).await
    } else {
        None
    };

    Some(UnfurledLinkCard {
        url: raw_url.to_owned(),
        platform,
        title,
        author,
        thumbnail_path,
    })
}

async fn resolve_redirect_url(client: &reqwest::Client, raw_url: &str) -> String {
    if let Ok(resp) = client
        .get(raw_url)
        .header("User-Agent", BROWSER_UA)
        .send()
        .await
    {
        let final_url = resp.url().as_str().to_owned();
        if !final_url.is_empty() {
            return final_url;
        }
    }
    raw_url.to_owned()
}

async fn fetch_youtube_meta(
    client: &reqwest::Client,
    parsed: &Url,
    raw_url: &str,
) -> (String, Option<String>, Option<String>) {
    let video_id = extract_youtube_video_id(parsed);
    let fallback_thumb = video_id
        .as_deref()
        .map(|id| format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg"));

    if let Ok(mut oembed) = Url::parse("https://www.youtube.com/oembed") {
        oembed
            .query_pairs_mut()
            .append_pair("url", raw_url)
            .append_pair("format", "json");
        if let Ok(resp) = client.get(oembed).send().await {
            if resp.status().is_success() {
                if let Ok(val) = resp.json::<serde_json::Value>().await {
                    let title = val
                        .get("title")
                        .and_then(|v| v.as_str())
                        .unwrap_or("Vídeo de YouTube")
                        .to_owned();
                    let author = val
                        .get("author_name")
                        .and_then(|v| v.as_str())
                        .map(str::to_owned);
                    let thumb = val
                        .get("thumbnail_url")
                        .and_then(|v| v.as_str())
                        .map(str::to_owned)
                        .or(fallback_thumb);
                    return (title, author, thumb);
                }
            }
        }
    }

    ("Vídeo de YouTube".to_owned(), None, fallback_thumb)
}

fn extract_youtube_video_id(url: &Url) -> Option<String> {
    let host = url.host_str()?.to_ascii_lowercase();
    if host == "youtu.be" {
        let seg = url.path().trim_start_matches('/').split('/').next()?;
        if !seg.is_empty() {
            return Some(seg.to_owned());
        }
    }
    if let Some((_, v)) = url.query_pairs().find(|(k, _)| k == "v") {
        if !v.is_empty() {
            return Some(v.into_owned());
        }
    }
    let segs: Vec<&str> = url.path().split('/').filter(|s| !s.is_empty()).collect();
    if segs.len() >= 2 && matches!(segs[0], "shorts" | "embed" | "live") {
        return Some(segs[1].to_owned());
    }
    None
}

async fn fetch_tiktok_meta(
    client: &reqwest::Client,
    raw_url: &str,
) -> (String, Option<String>, Option<String>) {
    // 1. Resolve short links (vm.tiktok.com, vt.tiktok.com, tiktok.com/t/...) first!
    let canonical = if raw_url.contains("vm.tiktok.com")
        || raw_url.contains("vt.tiktok.com")
        || raw_url.contains("/t/")
    {
        resolve_redirect_url(client, raw_url).await
    } else {
        raw_url.to_owned()
    };

    // Strip query tracking params for cleaner oEmbed matching
    let clean_url = canonical.split('?').next().unwrap_or(&canonical).to_owned();

    // 2. Official TikTok oEmbed endpoint
    if let Ok(mut oembed) = Url::parse("https://www.tiktok.com/oembed") {
        oembed.query_pairs_mut().append_pair("url", &clean_url);
        if let Ok(resp) = client.get(oembed).send().await {
            if resp.status().is_success() {
                if let Ok(val) = resp.json::<serde_json::Value>().await {
                    let title = val
                        .get("title")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or("Publicación de TikTok")
                        .chars()
                        .take(140)
                        .collect::<String>();
                    let author = val
                        .get("author_unique_id")
                        .or_else(|| val.get("author_name"))
                        .and_then(|v| v.as_str())
                        .map(|a| format!("@{}", a.trim_start_matches('@')));
                    let thumb = val
                        .get("thumbnail_url")
                        .and_then(|v| v.as_str())
                        .map(str::to_owned);
                    if thumb.is_some() {
                        return (title, author, thumb);
                    }
                }
            }
        }
    }

    // 3. Fallback: TikWM public JSON metadata API (returns cover thumbnail reliably for any TikTok URL!)
    if let Ok(mut api) = Url::parse("https://www.tikwm.com/api/") {
        api.query_pairs_mut().append_pair("url", &clean_url);
        if let Ok(resp) = client.get(api).send().await {
            if resp.status().is_success() {
                if let Ok(val) = resp.json::<serde_json::Value>().await {
                    if let Some(data) = val.get("data") {
                        let title = data
                            .get("title")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or("Publicación de TikTok")
                            .chars()
                            .take(140)
                            .collect::<String>();
                        let author = data
                            .get("author")
                            .and_then(|a| a.get("unique_id").or_else(|| a.get("nickname")))
                            .and_then(|v| v.as_str())
                            .map(|a| format!("@{}", a.trim_start_matches('@')));
                        let thumb = data
                            .get("cover")
                            .or_else(|| data.get("origin_cover"))
                            .and_then(|v| v.as_str())
                            .map(str::to_owned);
                        if thumb.is_some() {
                            return (title, author, thumb);
                        }
                    }
                }
            }
        }
    }

    // 4. Fallback: OpenGraph with Discord/Social crawler UA
    fetch_og_with_ua(client, &clean_url, DISCORD_BOT_UA, "Publicación de TikTok").await
}

async fn fetch_twitter_meta(
    client: &reqwest::Client,
    parsed: &Url,
    raw_url: &str,
) -> (String, Option<String>, Option<String>) {
    let segs: Vec<&str> = parsed.path().split('/').filter(|s| !s.is_empty()).collect();
    if segs.len() >= 3 && segs[1].eq_ignore_ascii_case("status") {
        let api_url = format!("https://api.fxtwitter.com/{}/status/{}", segs[0], segs[2]);
        if let Ok(resp) = client.get(&api_url).send().await {
            if resp.status().is_success() {
                if let Ok(val) = resp.json::<serde_json::Value>().await {
                    if let Some(tweet) = val.get("tweet") {
                        let text = tweet
                            .get("text")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or("Publicación en X")
                            .chars()
                            .take(150)
                            .collect::<String>();
                        let author = tweet
                            .get("author")
                            .and_then(|a| a.get("screen_name"))
                            .and_then(|s| s.as_str())
                            .map(|h| format!("@{h}"));
                        let thumb = tweet
                            .get("media")
                            .and_then(|m| {
                                m.get("photos")
                                    .and_then(|p| p.get(0))
                                    .and_then(|p| p.get("url"))
                                    .or_else(|| {
                                        m.get("videos")
                                            .and_then(|v| v.get(0))
                                            .and_then(|v| v.get("thumbnail_url"))
                                    })
                            })
                            .and_then(|u| u.as_str())
                            .map(str::to_owned)
                            .or_else(|| {
                                tweet
                                    .get("author")
                                    .and_then(|a| a.get("avatar_url"))
                                    .and_then(|u| u.as_str())
                                    .map(str::to_owned)
                            });
                        return (text, author, thumb);
                    }
                }
            }
        }
    }

    if let Ok(mut oembed) = Url::parse("https://publish.twitter.com/oembed") {
        oembed.query_pairs_mut().append_pair("url", raw_url);
        if let Ok(resp) = client.get(oembed).send().await {
            if resp.status().is_success() {
                if let Ok(val) = resp.json::<serde_json::Value>().await {
                    let author = val
                        .get("author_name")
                        .and_then(|v| v.as_str())
                        .map(str::to_owned);
                    return ("Publicación en X / Twitter".to_owned(), author, None);
                }
            }
        }
    }

    ("Publicación en X / Twitter".to_owned(), None, None)
}

async fn fetch_instagram_meta(
    client: &reqwest::Client,
    raw_url: &str,
) -> (String, Option<String>, Option<String>) {
    // 1. Meta's official social crawler User-Agent receives full og:title + og:image directly from Instagram!
    let (t1, a1, th1) =
        fetch_og_with_ua(client, raw_url, SOCIAL_BOT_UA, "Publicación de Instagram").await;
    if th1.is_some() {
        return (t1, a1, th1);
    }

    // 2. Try active Instagram embed/OpenGraph mirrors (kkinstagram & vxinstagram) with Discordbot UA
    if let Ok(parsed) = Url::parse(raw_url) {
        let path = parsed.path();
        for mirror_host in ["www.kkinstagram.com", "www.vxinstagram.com", "www.ddinstagram.com"] {
            let alt = format!("https://{mirror_host}{path}");
            let (t2, a2, th2) = fetch_og_with_ua(client, &alt, DISCORD_BOT_UA, &t1).await;
            if th2.is_some() {
                return (t2, a2.or(a1), th2);
            }
        }
    }

    (t1, a1, None)
}

async fn fetch_og_with_ua(
    client: &reqwest::Client,
    url: &str,
    user_agent: &str,
    default_title: &str,
) -> (String, Option<String>, Option<String>) {
    let Ok(resp) = client
        .get(url)
        .header("User-Agent", user_agent)
        .header("Accept", "text/html,application/xhtml+xml")
        .header("Accept-Language", "es-ES,es;q=0.9,en;q=0.8")
        .send()
        .await
    else {
        return (default_title.to_owned(), None, None);
    };
    if !resp.status().is_success() {
        return (default_title.to_owned(), None, None);
    }
    let Ok(html) = resp.text().await else {
        return (default_title.to_owned(), None, None);
    };

    let og_title = extract_meta_content(&html, "og:title")
        .or_else(|| extract_meta_content(&html, "twitter:title"))
        .or_else(|| extract_meta_content(&html, "og:description"))
        .map(|s| decode_html_entities(&s))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| default_title.to_owned());

    let og_image = extract_meta_content(&html, "og:image:secure_url")
        .or_else(|| extract_meta_content(&html, "og:image"))
        .or_else(|| extract_meta_content(&html, "twitter:image"))
        .map(|s| decode_html_entities(&s))
        .filter(|s| s.starts_with("http://") || s.starts_with("https://"));

    let og_author = extract_meta_content(&html, "twitter:creator")
        .or_else(|| extract_meta_content(&html, "og:site_name"))
        .map(|s| decode_html_entities(&s))
        .filter(|s| !s.trim().is_empty() && !s.eq_ignore_ascii_case("instagram"));

    (og_title.chars().take(150).collect(), og_author, og_image)
}

fn extract_meta_content(html: &str, prop_name: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let needle = prop_name.to_ascii_lowercase();
    let mut search_from = 0;

    while let Some(rel) = lower[search_from..].find("<meta") {
        let tag_start = search_from + rel;
        let Some(tag_end_rel) = lower[tag_start..].find('>') else {
            break;
        };
        let tag_end = tag_start + tag_end_rel + 1;
        let tag_orig = &html[tag_start..tag_end];
        let tag_low = &lower[tag_start..tag_end];
        search_from = tag_end;

        if tag_low.contains(&needle) {
            if let Some(c_pos) = tag_low.find("content=") {
                let after = &tag_orig[c_pos + 8..];
                let quote = after.chars().next()?;
                if quote == '"' || quote == '\'' {
                    let rest = &after[1..];
                    let end_q = rest.find(quote)?;
                    return Some(rest[..end_q].to_owned());
                }
            }
        }
    }
    None
}

fn decode_html_entities(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("\\u0026", "&")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&#x27;", "'")
        .replace("&#064;", "@")
}

async fn download_thumbnail_cached(
    client: &reqwest::Client,
    thumb_url: &str,
    cache_dir: &Path,
) -> Option<PathBuf> {
    if !thumb_url.starts_with("https://") && !thumb_url.starts_with("http://") {
        return None;
    }
    let _ = std::fs::create_dir_all(cache_dir);
    let hash_name = format!("thumb_{:016x}.jpg", fnv1a_64(thumb_url.as_bytes()));
    let dest = cache_dir.join(hash_name);
    if dest.exists() {
        return Some(dest);
    }

    let resp = client
        .get(thumb_url)
        .header("User-Agent", BROWSER_UA)
        .header("Accept", "image/webp,image/jpeg,image/png,*/*")
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let bytes = resp.bytes().await.ok()?;
    if bytes.is_empty() || bytes.len() > MAX_THUMBNAIL_BYTES {
        return None;
    }

    let decoded = image::load_from_memory(&bytes).ok()?;
    let resized = decoded.thumbnail(560, 320);
    resized
        .save_with_format(&dest, image::ImageFormat::Jpeg)
        .ok()?;
    Some(dest)
}

fn fnv1a_64(data: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in data {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}
