//! What differs between the networks: signing in, limits, and how a post is sent.

use super::*;
use crate::web::read_body;
use reqwest::header::{HeaderMap, CONTENT_TYPE, RETRY_AFTER, USER_AGENT};
use reqwest::multipart::{Form, Part};
use reqwest::{Client, RequestBuilder, StatusCode};
use std::ops::Range;
use std::time::Duration;
use unicode_segmentation::UnicodeSegmentation;
use url::Url;

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Network {
    Bluesky,
    Mastodon,
    Telegram,
    Discord,
    /// Networks that only let approved companies post by program, like Instagram. A person posts it.
    #[default]
    Hand,
}

impl Network {
    pub const ALL: [Self; 5] = [Self::Bluesky, Self::Mastodon, Self::Telegram, Self::Discord, Self::Hand];

    pub fn key(self) -> &'static str {
        match self {
            Self::Bluesky => "bluesky",
            Self::Mastodon => "mastodon",
            Self::Telegram => "telegram",
            Self::Discord => "discord",
            Self::Hand => "hand",
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Bluesky => "Bluesky",
            Self::Mastodon => "Mastodon",
            Self::Telegram => "Telegram",
            Self::Discord => "Discord",
            Self::Hand => "By hand",
        }
    }
}

impl Account {
    /// How long the network says a text is.
    pub fn count(&self, text: &str) -> usize {
        match self.network {
            Network::Bluesky => text.graphemes(true).count(),
            Network::Mastodon if self.link_counts > 0 => {
                let links = links(text);
                text.chars().count() - links.iter().map(|l| text[l.clone()].chars().count()).sum::<usize>() + links.len() * self.link_counts
            }
            Network::Mastodon | Network::Hand => text.chars().count(),
            // They don't say how they count emoji. This is the longest way.
            Network::Telegram | Network::Discord => text.encode_utf16().count(),
        }
    }

    pub fn most(&self, with_picture: bool) -> usize {
        if self.network == Network::Telegram && with_picture { 1024 } else { self.limit }
    }
}

/// Where the web addresses in a text are.
pub fn links(text: &str) -> Vec<Range<usize>> {
    let mut found: Vec<Range<usize>> = Vec::new();
    for (start, _) in text.match_indices("http") {
        let is_new = !text[..start].ends_with(char::is_alphanumeric) && found.last().is_none_or(|l| l.end <= start);
        if !is_new || !(text[start..].starts_with("https://") || text[start..].starts_with("http://")) { continue }
        let rest = &text[start..];
        let mut link = &rest[..rest.find(|c: char| c.is_whitespace() || "<>\"".contains(c)).unwrap_or(rest.len())];
        // A full stop or bracket after an address belongs to the sentence.
        while let Some(last) = link.chars().last().filter(|c| ".,;:!?'*".contains(*c) || (*c == ')' && link.matches(')').count() > link.matches('(').count())) {
            link = &link[..link.len() - last.len_utf8()];
        }
        if Url::parse(link).is_ok_and(|u| u.has_host()) { found.push(start..start + link.len()); }
    }
    found
}

/// Where the #tags are, with the # sign.
fn tags(text: &str) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    for (start, _) in text.match_indices('#') {
        if !(start == 0 || text[..start].ends_with(char::is_whitespace)) { continue }
        let word = &text[start + 1..];
        let word = &word[..word.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(word.len())];
        if word.chars().any(|c| !c.is_numeric()) && word.chars().count() <= 64 { found.push(start..start + 1 + word.len()); }
    }
    found
}

/// Bluesky doesn't look for links and tags itself. It wants their places, counted in bytes.
fn facets(text: &str) -> Vec<Value> {
    let links = links(text);
    let is_in_link = |tag: &Range<usize>| links.iter().any(|l| l.contains(&tag.start));
    let tags = tags(text).into_iter().filter(|t| !is_in_link(t)).map(|t| (t.clone(), json!({ "$type": "app.bsky.richtext.facet#tag", "tag": text[t.start + 1..t.end] })));
    links.iter().map(|l| (l.clone(), json!({ "$type": "app.bsky.richtext.facet#link", "uri": text[l.clone()] }))).chain(tags)
        .map(|(place, feature)| json!({ "index": { "byteStart": place.start, "byteEnd": place.end }, "features": [feature] })).collect()
}

/// Passwords go there, so it must be encrypted, unless it's on this computer.
fn is_safe(url: &Url) -> bool {
    url.has_host() && (url.scheme() == "https" || (url.scheme() == "http" && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))))
}

pub fn clean_server(network: Network, typed: &str) -> Result<String> {
    let typed = typed.trim().trim_end_matches('/');
    let server = match (network, typed) {
        (Network::Discord | Network::Hand, _) => return Ok(String::new()),
        (Network::Bluesky, "") => "https://bsky.social".into(),
        (Network::Telegram, "") => "https://api.telegram.org".into(),
        (_, typed) if typed.contains("://") => typed.to_owned(),
        (_, typed) => format!("https://{typed}"),
    };
    match Url::parse(&server) {
        Ok(url) if is_safe(&url) && url.path() == "/" && url.query().is_none() && url.username().is_empty() => Ok(server),
        _ => Err(AppError::invalid("Enter the server like mastodon.social")),
    }
}

pub fn clean_secret(network: Network, typed: &str) -> Result<String> {
    let typed = typed.trim();
    let is_good = !typed.is_empty() && typed.len() <= 2000 && typed.chars().all(|c| c.is_ascii_graphic() || (network == Network::Bluesky && !c.is_control()));
    match network {
        Network::Hand => Ok(String::new()),
        Network::Bluesky if is_good => Ok(typed.into()),
        Network::Bluesky => Err(AppError::invalid("Enter the app password")),
        Network::Mastodon if is_good => Ok(typed.into()),
        Network::Mastodon => Err(AppError::invalid("Enter the access token")),
        // It becomes part of an address.
        Network::Telegram if is_good && typed.bytes().all(|b| b.is_ascii_alphanumeric() || b":_-".contains(&b)) => Ok(typed.into()),
        Network::Telegram => Err(AppError::invalid("The bot token looks like 123456:ABC-DEF")),
        Network::Discord if is_good && Url::parse(typed).is_ok_and(|u| is_safe(&u) && u.path().contains("/api/webhooks/")) => Ok(typed.into()),
        Network::Discord => Err(AppError::invalid("The webhook address looks like https://discord.com/api/webhooks/…")),
    }
}

pub enum Problem {
    /// Surely not posted. It may work later, after this many seconds if the network said so.
    Again(String, u64),
    /// Surely not posted, and trying again won't help.
    Refused(String),
    /// Maybe posted.
    Unclear(String),
}

impl Problem {
    fn text(self) -> String {
        match self { Self::Again(text, _) | Self::Refused(text) | Self::Unclear(text) => text }
    }
}

type Tried<T> = std::result::Result<T, Problem>;

/// The reason a network gives, wherever it puts it.
fn reason(body: &Value) -> String {
    let said = ["message", "description", "error_description", "error"].iter().find_map(|k| body[*k].as_str()).unwrap_or("");
    said.chars().filter(|c| !c.is_control()).take(300).collect()
}

/// Sends a request and reads the answer. `posts` is set for the one that makes the post appear.
/// The errors of reqwest contain the address, and with it the token of a bot, so they are never shown.
async fn call(request: RequestBuilder, posts: bool) -> Tried<(StatusCode, Value)> {
    let mut response = request.send().await.map_err(|e| {
        if posts && !e.is_connect() { Problem::Unclear("The network didn't answer".into()) } else { Problem::Again("The network can't be reached".into(), 0) }
    })?;
    let (status, headers) = (response.status(), response.headers().clone());
    let body = read_body(&mut response, 1024 * 1024).await.unwrap_or_default();
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    if status.is_success() { return Ok((status, body)) }
    let said = reason(&body);
    let text = if said.is_empty() { format!("The network answered with error {}", status.as_u16()) } else { format!("The network answered: {said}") };
    Err(match status.as_u16() {
        429 => Problem::Again("Too many posts for this network right now".into(), wait(&headers, &body)),
        500.. if posts => Problem::Unclear(text),
        500.. => Problem::Again(text, 0),
        _ => Problem::Refused(text),
    })
}

fn wait(headers: &HeaderMap, body: &Value) -> u64 {
    let header = headers.get(RETRY_AFTER).and_then(|h| h.to_str().ok()?.parse::<f64>().ok());
    let seconds = header.or(body["retry_after"].as_f64()).or(body["parameters"]["retry_after"].as_f64()).unwrap_or(0.0);
    seconds.clamp(0.0, 86_400.0).ceil() as u64
}

fn string(value: &Value) -> String {
    value.as_str().unwrap_or("").to_owned()
}

/// Numbers and names that become part of a link.
fn plain(value: &Value) -> Option<String> {
    let text = value.as_str().map_or_else(|| value.as_u64().map(|n| n.to_string()).unwrap_or_default(), str::to_owned);
    (!text.is_empty() && text.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))).then_some(text)
}

async fn sign_in(http: &Client, account: &Account, secret: &str) -> Tried<Value> {
    let request = http.post(format!("{}/xrpc/com.atproto.server.createSession", account.server)).json(&json!({ "identifier": account.handle, "password": secret }));
    call(request, false).await.map(|(_, body)| body)
}

/// Discord asks programs to name themselves like this.
fn discord(request: RequestBuilder, site: &str) -> RequestBuilder {
    request.header(USER_AGENT, format!("DiscordBot ({}, {})", if site.is_empty() { "http://localhost" } else { site }, env!("CARGO_PKG_VERSION")))
}

/// Tries the password or token, and learns the limits. Returns a name for the account.
pub async fn look(http: &Client, account: &mut Account, secret: &str) -> std::result::Result<String, String> {
    look_up(http, account, secret).await.map_err(|p| format!("Not connected. {}", p.text()))
}

async fn look_up(http: &Client, account: &mut Account, secret: &str) -> Tried<String> {
    let odd = || Problem::Refused("This server gave an unexpected answer. Check the address".into());
    match account.network {
        Network::Hand => Ok(String::new()),
        Network::Bluesky => {
            account.handle = account.handle.trim_start_matches('@').to_owned();
            let session = sign_in(http, account, secret).await?;
            let handle = plain(&session["handle"]).ok_or_else(odd)?;
            (account.link, account.limit) = (format!("https://bsky.app/profile/{handle}/post/"), 300);
            Ok(format!("Bluesky {handle}"))
        }
        Network::Mastodon => {
            let me = call(http.get(format!("{}/api/v1/accounts/verify_credentials", account.server)).bearer_auth(secret), false).await?.1;
            account.handle = plain(&me["acct"]).ok_or_else(odd)?;
            let server = call(http.get(format!("{}/api/v2/instance", account.server)), false).await?.1;
            let number = |name: &str| server["configuration"]["statuses"][name].as_u64().map(|n| n as usize);
            (account.limit, account.link_counts) = (number("max_characters").unwrap_or(500), number("characters_reserved_per_url").unwrap_or(23));
            Ok(format!("Mastodon {}@{}", account.handle, account.server.split("://").last().unwrap_or("")))
        }
        Network::Telegram => {
            let is_number = account.handle.trim_start_matches('-').bytes().all(|b| b.is_ascii_digit());
            if account.handle.is_empty() || !(is_number || account.handle.starts_with('@')) { return Err(Problem::Refused("Enter the channel like @harborbikes".into())) }
            let chat = call(http.post(format!("{}/bot{secret}/getChat", account.server)).json(&json!({ "chat_id": account.handle })), false).await?.1;
            account.link = plain(&chat["result"]["username"]).map_or_else(String::new, |name| format!("https://t.me/{name}/"));
            account.limit = 4096;
            Ok(format!("Telegram {}", string(&chat["result"]["title"])))
        }
        Network::Discord => {
            let hook = call(discord(http.get(secret), ""), false).await?.1;
            let (server, channel) = (plain(&hook["guild_id"]).ok_or_else(odd)?, plain(&hook["channel_id"]).ok_or_else(odd)?);
            (account.link, account.limit) = (format!("https://discord.com/channels/{server}/{channel}/"), 2000);
            Ok(format!("Discord {}", string(&hook["name"])))
        }
    }
}

pub struct Job<'a> {
    pub account: &'a Account,
    pub secret: &'a str,
    pub text: &'a str,
    /// A JPG.
    pub picture: Option<&'a [u8]>,
    pub size: (u32, u32),
    pub alt: &'a str,
    pub key: String,
    pub now: u64,
    pub site: &'a str,
}

fn jpg(bytes: &[u8]) -> Tried<Part> {
    Part::bytes(bytes.to_vec()).file_name("picture.jpg").mime_str("image/jpeg").map_err(|_| Problem::Refused("The picture can't be sent".into()))
}

/// "2026-12-22T09:30:00.000Z"
fn iso_time(ms: u64) -> String {
    let day = Date::parse("1970-01-01").map_or_else(String::new, |d| d.plus_days((ms / 86_400_000) as u32).iso());
    let seconds = ms / 1000 % 86_400;
    format!("{day}T{:02}:{:02}:{:02}.{:03}Z", seconds / 3600, seconds / 60 % 60, seconds % 60, ms % 1000)
}

/// Returns the address of the post, or nothing when the network doesn't say.
pub async fn publish(http: &Client, job: &Job<'_>) -> Tried<String> {
    let link = |id: &Value| plain(id).filter(|_| !job.account.link.is_empty()).map_or_else(String::new, |id| format!("{}{id}", job.account.link));
    let server = &job.account.server;
    match job.account.network {
        Network::Bluesky => {
            let session = sign_in(http, job.account, job.secret).await?;
            let token = session["accessJwt"].as_str().unwrap_or("");
            let mut record = json!({ "$type": "app.bsky.feed.post", "text": job.text, "createdAt": iso_time(job.now), "facets": facets(job.text) });
            if let Some(picture) = job.picture {
                let request = http.post(format!("{server}/xrpc/com.atproto.repo.uploadBlob")).bearer_auth(token).header(CONTENT_TYPE, "image/jpeg").body(picture.to_vec());
                let blob = call(request, false).await?.1["blob"].take();
                record["embed"] = json!({ "$type": "app.bsky.embed.images", "images": [{ "alt": job.alt, "image": blob, "aspectRatio": { "width": job.size.0, "height": job.size.1 } }] });
            }
            let body = json!({ "repo": session["did"], "collection": "app.bsky.feed.post", "record": record });
            let done = call(http.post(format!("{server}/xrpc/com.atproto.repo.createRecord")).bearer_auth(token).json(&body), true).await?.1;
            Ok(link(&json!(done["uri"].as_str().and_then(|u| u.rsplit('/').next()))))
        }
        Network::Mastodon => {
            let mut body = json!({ "status": job.text });
            if let Some(picture) = job.picture {
                let form = Form::new().part("file", jpg(picture)?).text("description", job.alt.to_owned());
                let (mut status, media) = call(http.post(format!("{server}/api/v2/media")).bearer_auth(job.secret).multipart(form), false).await?;
                let id = plain(&media["id"]).ok_or_else(|| Problem::Refused("The network didn't take the picture".into()))?;
                let mut looks = 0;
                // 202 and 206 mean that the picture is still being prepared.
                while status != StatusCode::OK {
                    if looks == 30 { return Err(Problem::Again("The network is still preparing the picture".into(), 0)) }
                    looks += 1;
                    tokio::time::sleep(Duration::from_secs(1)).await;
                    status = call(http.get(format!("{server}/api/v1/media/{id}")).bearer_auth(job.secret), false).await?.0;
                }
                body["media_ids"] = json!([id]);
            }
            let request = http.post(format!("{server}/api/v1/statuses")).bearer_auth(job.secret).header("Idempotency-Key", &job.key).json(&body);
            match call(request, true).await {
                Ok((_, post)) => Ok(string(&post["url"])).map(|url| if crate::input::check_url(&url).is_ok() { url } else { String::new() }),
                // The key makes sure that it appears once, so trying again is safe.
                Err(Problem::Unclear(why)) => Err(Problem::Again(why, 0)),
                Err(other) => Err(other),
            }
        }
        Network::Telegram => {
            let bot = format!("{server}/bot{}", job.secret);
            let request = match job.picture {
                None => http.post(format!("{bot}/sendMessage")).json(&json!({ "chat_id": job.account.handle, "text": job.text })),
                Some(picture) => http.post(format!("{bot}/sendPhoto")).multipart(Form::new().text("chat_id", job.account.handle.clone()).text("caption", job.text.to_owned()).part("photo", jpg(picture)?)),
            };
            Ok(link(&call(request, true).await?.1["result"]["message_id"]))
        }
        Network::Discord => {
            let mut address = Url::parse(job.secret).map_err(|_| Problem::Refused("The webhook address is wrong".into()))?;
            address.query_pairs_mut().append_pair("wait", "true");
            // Without this, "@everyone" in a text would wake up everyone.
            let mut body = json!({ "content": job.text, "allowed_mentions": { "parse": [] } });
            let request = match job.picture {
                None => http.post(address).json(&body),
                Some(picture) => {
                    body["attachments"] = json!([{ "id": 0, "filename": "picture.jpg", "description": job.alt }]);
                    http.post(address).multipart(Form::new().text("payload_json", body.to_string()).part("files[0]", jpg(picture)?))
                }
            };
            Ok(link(&call(discord(request, job.site), true).await?.1["id"]))
        }
        Network::Hand => Err(Problem::Refused("This is posted by hand".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_ends_before_the_full_stop() {
        let text = "Größe: https://example.com/a_(b). Or (http://b.org)!";
        assert_eq!(links(text).into_iter().map(|l| &text[l]).collect::<Vec<_>>(), ["https://example.com/a_(b)", "http://b.org"]);
    }

    #[test]
    fn bluesky_gets_places_in_bytes() {
        assert_eq!(facets("Ü #bike")[0]["index"], json!({ "byteStart": 3, "byteEnd": 8 }));
    }

    #[test]
    fn numbers_are_no_tags() {
        assert!(tags("We are #1, a#b").is_empty());
    }

    #[test]
    fn times_are_written_like_bluesky_wants_them() {
        assert_eq!(iso_time(1_709_236_805_007), "2024-02-29T20:00:05.007Z");
    }

    #[test]
    fn passwords_only_go_to_encrypted_servers() {
        assert!(clean_server(Network::Mastodon, "http://example.com").is_err());
    }
}
