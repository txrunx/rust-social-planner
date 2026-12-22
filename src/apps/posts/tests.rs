use super::send::publish_next;
use super::*;
use crate::tests::{listen, server_with, Server};
use axum::extract::Request;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use reqwest::Method;
use std::io::Cursor;
use std::sync::{Arc, Mutex};

type Calls = Arc<Mutex<Vec<(String, String, String)>>>;

/// Stands in for every network. Notes what it gets: address, key and body.
async fn network(answer: impl Fn(&str) -> Option<(u16, Value)> + Clone + Send + Sync + 'static) -> (String, Calls) {
    let calls = Calls::default();
    let noted = calls.clone();
    let router = Router::new().fallback(move |request: Request| {
        let (answer, noted) = (answer.clone(), noted.clone());
        async move {
            let path = request.uri().path().to_owned();
            let key = request.headers().get("idempotency-key").map_or("", |k| k.to_str().unwrap()).to_owned();
            let body = axum::body::to_bytes(request.into_body(), usize::MAX).await.unwrap();
            noted.lock().unwrap().push((path.clone(), key, String::from_utf8_lossy(&body).into_owned()));
            let (status, body) = answer(&path).unwrap_or_else(|| (200, usual(&path)));
            (StatusCode::from_u16(status).unwrap(), Json(body)).into_response() as Response
        }
    });
    (format!("http://{}", listen(router).await), calls)
}

fn usual(path: &str) -> Value {
    match path.rsplit('/').next().unwrap() {
        "com.atproto.server.createSession" => json!({ "accessJwt": "t", "handle": "harbor.bsky.social", "did": "did:plc:abc" }),
        "com.atproto.repo.uploadBlob" => json!({ "blob": { "$type": "blob", "ref": { "$link": "bafy" } } }),
        "com.atproto.repo.createRecord" => json!({ "uri": "at://did:plc:abc/app.bsky.feed.post/3kabc" }),
        "verify_credentials" => json!({ "acct": "harbor" }),
        "instance" => json!({ "configuration": { "statuses": { "max_characters": 600, "characters_reserved_per_url": 23 } } }),
        "statuses" => json!({ "url": "https://mastodon.example/@harbor/1" }),
        "media" => json!({ "id": "77" }),
        "getChat" => json!({ "ok": true, "result": { "title": "Harbor", "username": "harborbikes" } }),
        "sendMessage" | "sendPhoto" => json!({ "ok": true, "result": { "message_id": 12 } }),
        _ => json!({ "id": "900", "name": "News", "guild_id": "1", "channel_id": "2" }),
    }
}

struct Setup { s: Server, admin: String, calls: Calls, net: String }

impl Setup {
    /// With one account that is connected to the stand-in.
    async fn with(network_name: &str, settings: &str, answer: impl Fn(&str) -> Option<(u16, Value)> + Clone + Send + Sync + 'static) -> Self {
        let s = server_with(settings).await;
        let admin = s.setup().await;
        let (net, calls) = network(answer).await;
        let t = Self { s, admin, calls, net };
        assert_eq!(t.connect(network_name).await.0, 200);
        t.calls.lock().unwrap().clear();
        t
    }

    async fn new(network_name: &str) -> Self {
        Self::with(network_name, "", |_| None).await
    }

    async fn connect(&self, name: &str) -> (u16, Value) {
        let secret = if name == "discord" { format!("{}/api/webhooks/5/abc", self.net) } else { "12:secret".to_owned() };
        let body = json!({ "network": name, "server": self.net, "handle": "@harbor", "secret": secret, "name": if name == "hand" { "Instagram" } else { "" } });
        let (status, body, _) = self.s.call(&self.admin, Method::POST, "/api/posts/accounts", body).await;
        (status, body)
    }

    async fn add(&self, who: &str, body: Value) -> (u16, Value) {
        let (status, body, _) = self.s.call(who, Method::POST, "/api/posts", body).await;
        (status, body)
    }

    /// Posts right away on the first account, and returns how it went.
    async fn post_now(&self, text: &str) -> Value {
        assert_eq!(self.add(&self.admin, json!({ "text": text, "accounts": [1], "now": true })).await.0, 200);
        self.publish().await
    }

    async fn publish(&self) -> Value {
        while publish_next(&self.s.app).await.unwrap() {}
        self.outcome().await
    }

    async fn outcome(&self) -> Value {
        self.s.call(&self.admin, Method::GET, "/api/posts/1", Value::Null).await.1["outcomes"][0].clone()
    }

    fn sent(&self, end: &str) -> Vec<String> {
        self.calls.lock().unwrap().iter().filter(|c| c.0.ends_with(end)).map(|c| c.2.clone()).collect()
    }

    /// Moves the time of the first post.
    fn set_time(&self, at: u64) {
        change(&self.s.app, 1, |_, p| { p.outcomes[0].at = at; Ok(()) }).unwrap();
    }

    async fn picture(&self, id: u64) -> u16 {
        let mut png = Cursor::new(Vec::new());
        image::RgbImage::new(40, 30).write_to(&mut png, image::ImageFormat::Png).unwrap();
        self.s.request(&self.admin, Method::PUT, &format!("/api/posts/{id}/picture")).body(png.into_inner()).send().await.unwrap().status().as_u16()
    }
}

fn tomorrow(t: &Setup) -> String {
    Date::today(&t.s.app.config).plus_days(1).iso()
}

#[tokio::test]
async fn bluesky_gets_the_text_and_answers_with_a_link() {
    let t = Setup::new("bluesky").await;
    assert_eq!(t.post_now("Hello").await["link"], "https://bsky.app/profile/harbor.bsky.social/post/3kabc");
}

#[tokio::test]
async fn bluesky_gets_the_picture_with_its_shape() {
    let t = Setup::new("bluesky").await;
    t.add(&t.admin, json!({ "text": "Look", "accounts": [1] })).await;
    t.picture(1).await;
    t.s.call(&t.admin, Method::PUT, "/api/posts/1", json!({ "text": "Look", "accounts": [1], "now": true })).await;
    t.publish().await;
    let record: Value = serde_json::from_str(&t.sent("createRecord")[0]).unwrap();
    assert_eq!(record["record"]["embed"]["images"][0]["aspectRatio"], json!({ "width": 40, "height": 30 }));
}

#[tokio::test]
async fn mastodon_answers_with_a_link() {
    let t = Setup::new("mastodon").await;
    assert_eq!(t.post_now("Hello").await["link"], "https://mastodon.example/@harbor/1");
}

#[tokio::test]
async fn mastodon_waits_until_the_picture_is_ready() {
    let t = Setup::with("mastodon", "", |path| path.ends_with("/media").then(|| (202, json!({ "id": "77" })))).await;
    t.add(&t.admin, json!({ "text": "Look", "accounts": [1] })).await;
    t.picture(1).await;
    t.s.call(&t.admin, Method::PUT, "/api/posts/1", json!({ "text": "Look", "accounts": [1], "now": true })).await;
    t.publish().await;
    assert_eq!((t.sent("/media/77").len(), t.sent("/statuses")[0].contains("[\"77\"]")), (1, true));
}

#[tokio::test]
async fn mastodon_tries_again_with_the_same_key() {
    let t = Setup::with("mastodon", "", |path| path.ends_with("/statuses").then_some((502, Value::Null))).await;
    t.post_now("Hello").await;
    t.set_time(now_ms());
    t.publish().await;
    let calls = t.calls.lock().unwrap();
    assert!(calls.len() == 2 && !calls[0].1.is_empty() && calls[0].1 == calls[1].1);
}

#[tokio::test]
async fn telegram_answers_with_a_link() {
    let t = Setup::new("telegram").await;
    assert_eq!(t.post_now("Hello").await["link"], "https://t.me/harborbikes/12");
}

#[tokio::test]
async fn discord_wakes_up_nobody() {
    let t = Setup::new("discord").await;
    t.post_now("Hello @everyone").await;
    let sent: Value = serde_json::from_str(&t.sent("/api/webhooks/5/abc")[0]).unwrap();
    assert_eq!(sent["allowed_mentions"], json!({ "parse": [] }));
}

#[tokio::test]
async fn posts_wait_for_their_time() {
    let t = Setup::new("bluesky").await;
    t.add(&t.admin, json!({ "text": "Later", "accounts": [1], "day": tomorrow(&t), "time": "09:30" })).await;
    assert_eq!((t.publish().await["state"].clone(), t.calls.lock().unwrap().len()), (json!("waiting"), 0));
}

#[tokio::test]
async fn times_are_in_the_client_time_zone() {
    let t = Setup::with("bluesky", "utc_offset = \"+05:30\"", |_| None).await;
    let post = t.add(&t.admin, json!({ "text": "Later", "accounts": [1], "day": tomorrow(&t), "time": "09:30" })).await.1;
    assert_eq!(post["when"].as_u64().unwrap() % 86_400_000, 4 * 3_600_000);
}

#[tokio::test]
async fn an_unclear_answer_is_never_repeated() {
    let t = Setup::with("bluesky", "", |path| path.ends_with("createRecord").then_some((502, Value::Null))).await;
    assert_eq!((t.post_now("Hello").await["state"].clone(), t.sent("createRecord").len()), (json!("unclear"), 1));
}

#[tokio::test]
async fn a_stop_while_posting_is_never_repeated() {
    let t = Setup::new("bluesky").await;
    t.add(&t.admin, json!({ "text": "Hello", "accounts": [1], "now": true })).await;
    change(&t.s.app, 1, |_, p| { p.outcomes[0].state = Progress::Trying; Ok(()) }).unwrap();
    assert_eq!((t.publish().await["state"].clone(), t.calls.lock().unwrap().len()), (json!("unclear"), 0));
}

#[tokio::test]
async fn a_busy_network_says_when_to_come_back() {
    let t = Setup::with("telegram", "", |path| path.ends_with("sendMessage").then(|| (429, json!({ "ok": false, "parameters": { "retry_after": 1800 } })))).await;
    let outcome = t.post_now("Hello").await;
    let wait = outcome["at"].as_u64().unwrap() - now_ms();
    assert!(outcome["state"] == "waiting" && (1_700_000..=1_800_000).contains(&wait), "{outcome}");
}

#[tokio::test]
async fn it_gives_up_after_five_tries() {
    let t = Setup::new("bluesky").await;
    t.add(&t.admin, json!({ "text": "Hello", "accounts": [1], "now": true })).await;
    change(&t.s.app, 1, |_, p| { p.outcomes[0].tries = 4; Ok(()) }).unwrap();
    // Nothing listens there.
    t.s.app.db.write(|w| { let mut a: Account = w.get(ACCOUNTS, 1)?.unwrap(); a.server = "http://127.0.0.1:1".into(); w.put(ACCOUNTS, 1, &a) }).unwrap();
    assert_eq!(t.publish().await["state"], "failed");
}

#[tokio::test]
async fn a_refusal_shows_the_reason() {
    let t = Setup::with("telegram", "", |path| path.ends_with("sendMessage").then(|| (403, json!({ "ok": false, "description": "bot is not a member" })))).await;
    assert_eq!(t.post_now("Hello").await["problem"], "The network answered: bot is not a member");
}

#[tokio::test]
async fn posts_that_missed_their_time_stay_offline() {
    let t = Setup::new("bluesky").await;
    t.add(&t.admin, json!({ "text": "Merry Christmas", "accounts": [1], "now": true })).await;
    t.set_time(now_ms() - 7 * 3_600_000);
    assert_eq!((t.publish().await["state"].clone(), t.calls.lock().unwrap().len()), (json!("failed"), 0));
}

#[tokio::test]
async fn try_again_posts_it() {
    let t = Setup::new("bluesky").await;
    t.add(&t.admin, json!({ "text": "Late", "accounts": [1], "now": true })).await;
    t.set_time(1);
    t.publish().await;
    t.s.send_form(&t.admin, "/posts/1/1/again", "").await;
    assert_eq!(t.publish().await["state"], "sent");
}

#[tokio::test]
async fn posts_by_hand_ask_a_person() {
    let t = Setup::new("hand").await;
    assert_eq!(t.post_now("Hello").await["state"], "due");
    t.s.send_form(&t.admin, "/posts/1/1/online", "link=https%3A%2F%2Finstagram.com%2Fp%2F1").await;
    assert_eq!(t.outcome().await["link"], "https://instagram.com/p/1");
}

#[tokio::test]
async fn an_account_can_have_its_own_text() {
    let t = Setup::new("telegram").await;
    t.add(&t.admin, json!({ "text": "Long", "texts": [{ "account": 1, "text": "Short" }], "accounts": [1], "now": true })).await;
    t.publish().await;
    assert!(t.sent("sendMessage")[0].contains("Short"));
}

#[tokio::test]
async fn too_long_texts_are_refused_before_the_time_comes() {
    let t = Setup::new("bluesky").await;
    let plan = |text: String| json!({ "text": text, "accounts": [1], "now": true });
    // One family is one character for Bluesky.
    assert_eq!((t.add(&t.admin, plan("👨‍👩‍👧".repeat(100))).await.0, t.add(&t.admin, plan("a".repeat(301))).await.0), (200, 422));
}

#[tokio::test]
async fn mastodon_counts_links_as_23() {
    let t = Setup::new("mastodon").await;
    let text = format!("{} https://example.com/{}", "a".repeat(576), "b".repeat(300));
    assert_eq!(t.add(&t.admin, json!({ "text": text, "accounts": [1], "now": true })).await.0, 200);
}

#[tokio::test]
async fn a_telegram_picture_allows_less_text() {
    let t = Setup::new("telegram").await;
    t.add(&t.admin, json!({ "text": "a".repeat(1100), "accounts": [1], "day": tomorrow(&t), "time": "09:30" })).await;
    assert_eq!(t.picture(1).await, 422);
}

#[tokio::test]
async fn times_in_the_past_are_refused() {
    let t = Setup::new("bluesky").await;
    assert_eq!(t.add(&t.admin, json!({ "text": "a", "accounts": [1], "day": "2024-01-01", "time": "09:30" })).await.0, 422);
}

#[tokio::test]
async fn published_posts_cannot_change() {
    let t = Setup::new("bluesky").await;
    t.post_now("Hello").await;
    assert_eq!(t.s.call(&t.admin, Method::PUT, "/api/posts/1", json!({ "text": "Bye", "accounts": [1] })).await.0, 409);
}

#[tokio::test]
async fn with_approval_an_editor_can_only_ask() {
    let t = Setup::with("bluesky", "[posts]\napproval = true", |_| None).await;
    let editor = t.s.add_user(&t.admin, "editor").await;
    assert_eq!(t.add(&editor, json!({ "text": "Hello", "accounts": [1], "now": true })).await.1["stage"], "asked");
    assert_eq!(t.s.call(&editor, Method::POST, "/api/posts/1/approve", Value::Null).await.0, 403);
}

#[tokio::test]
async fn an_approved_post_is_published() {
    let t = Setup::with("bluesky", "[posts]\napproval = true", |_| None).await;
    let editor = t.s.add_user(&t.admin, "editor").await;
    t.add(&editor, json!({ "text": "Hello", "accounts": [1], "now": true })).await;
    t.s.send_form(&t.admin, "/posts/1/approve", "").await;
    assert_eq!(t.publish().await["state"], "sent");
}

#[tokio::test]
async fn an_editor_who_changes_an_approved_post_asks_again() {
    let t = Setup::with("bluesky", "[posts]\napproval = true", |_| None).await;
    let editor = t.s.add_user(&t.admin, "editor").await;
    t.add(&t.admin, json!({ "text": "Hello", "accounts": [1], "day": tomorrow(&t), "time": "09:30" })).await;
    assert_eq!(t.s.call(&editor, Method::PUT, "/api/posts/1", json!({ "text": "Bye", "accounts": [1] })).await.1["stage"], "asked");
}

#[tokio::test]
async fn viewers_see_the_plan_but_no_drafts() {
    let t = Setup::new("bluesky").await;
    t.add(&t.admin, json!({ "text": "Draft" })).await;
    t.add(&t.admin, json!({ "text": "Planned", "accounts": [1], "day": tomorrow(&t), "time": "09:30" })).await;
    let viewer = t.s.add_user(&t.admin, "viewer").await;
    assert_eq!(t.s.call(&viewer, Method::GET, "/api/posts", Value::Null).await.1.as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn viewers_cannot_write() {
    let t = Setup::new("bluesky").await;
    let viewer = t.s.add_user(&t.admin, "viewer").await;
    assert_eq!(t.add(&viewer, json!({ "text": "Hello" })).await.0, 403);
}

#[tokio::test]
async fn editors_cannot_connect_accounts() {
    let t = Setup::new("bluesky").await;
    let editor = t.s.add_user(&t.admin, "editor").await;
    assert_eq!(t.s.call(&editor, Method::POST, "/api/posts/accounts", json!({ "network": "hand", "name": "X" })).await.0, 403);
}

#[tokio::test]
async fn a_wrong_password_is_noticed_when_connecting() {
    let t = Setup::with("hand", "", |path| path.ends_with("createSession").then(|| (401, json!({ "message": "Invalid identifier or password" })))).await;
    assert_eq!(t.connect("bluesky").await.0, 422);
}

#[tokio::test]
async fn passwords_never_come_back() {
    let t = Setup::new("telegram").await;
    let accounts = t.s.call(&t.admin, Method::GET, "/api/posts/accounts", Value::Null).await.1.to_string();
    assert!(!accounts.contains("secret") && !t.s.page(&t.admin, "/posts/accounts").await.1.contains("12:secret"));
}

#[tokio::test]
async fn an_account_in_use_stays() {
    let t = Setup::new("bluesky").await;
    t.add(&t.admin, json!({ "text": "Later", "accounts": [1], "day": tomorrow(&t), "time": "09:30" })).await;
    assert_eq!(t.s.call(&t.admin, Method::DELETE, "/api/posts/accounts/1", Value::Null).await.0, 409);
}

#[tokio::test]
async fn use_again_copies_the_picture() {
    let t = Setup::new("bluesky").await;
    t.add(&t.admin, json!({ "text": "Look" })).await;
    t.picture(1).await;
    t.s.send_form(&t.admin, "/posts/1/copy", "").await;
    assert_eq!(t.s.page(&t.admin, "/posts/2/small").await.0, 200);
}

#[tokio::test]
async fn the_form_keeps_what_was_typed() {
    let t = Setup::new("bluesky").await;
    let form = reqwest::multipart::Form::new().text("text", "Dear customers").text("account", "1").text("action", "plan");
    let answer = t.s.request(&t.admin, Method::POST, "/posts/new").multipart(form).send().await.unwrap();
    assert_eq!(answer.status(), 422);
    assert!(answer.text().await.unwrap().contains("Dear customers"));
}

#[tokio::test]
async fn the_calendar_shows_planned_posts() {
    let t = Setup::new("bluesky").await;
    let day = tomorrow(&t);
    t.add(&t.admin, json!({ "text": "<b>Spring sale</b>", "accounts": [1], "day": day, "time": "09:30" })).await;
    assert!(t.s.page(&t.admin, &format!("/posts?month={}", &day[..7])).await.1.contains("&lt;b&gt;Spring sale"));
}
