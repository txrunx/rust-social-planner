//! Social posts: write once, choose the time, and publish to several accounts.

mod networks;
mod pages;
mod send;
#[cfg(test)]
mod tests;

pub use pages::MENU;
pub use send::{publish_posts, Engine};

use crate::auth::{Role, User};
use crate::date::Date;
use crate::db::{require, Reader, Writer};
use crate::error::{AppError, Result};
use crate::input::{required, text};
use crate::{now_ms, picture, App};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use networks::Network;
use redb::{ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const POSTS: &str = "posts";
const ACCOUNTS: &str = "posts_accounts";
/// account -> its password, token or webhook. Never sent to a browser.
const SECRETS: TableDefinition<u64, &str> = TableDefinition::new("posts_secrets");
/// (post, which picture) -> a JPG
const PICTURES: TableDefinition<(u64, u8), &[u8]> = TableDefinition::new("posts_pictures");
const FULL: u8 = 0;
const THUMB: u8 = 1;

const MOST_UPLOAD: usize = 25 * 1024 * 1024;
/// Bluesky allows 2 MB, and older servers half of that.
const MOST_PICTURE: usize = 950_000;
const MOST_DAYS_AHEAD: u64 = 730;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Account {
    id: u64,
    network: Network,
    /// How people here call it.
    name: String,
    /// Like "https://mastodon.social".
    server: String,
    /// The sign-in name or channel.
    handle: String,
    /// Where its posts are. The post's own number comes after it.
    link: String,
    /// The most characters for one post. 0 when unknown.
    limit: usize,
    /// How many characters any link counts as. 0 for its real length.
    link_counts: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Own {
    account: u64,
    text: String,
}

/// What people write.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Draft {
    text: String,
    accounts: Vec<u64>,
    /// Accounts that get a different text.
    texts: Vec<Own>,
    /// Describes the picture for people who can't see it.
    alt: String,
}

impl Draft {
    fn text_for(&self, account: u64) -> &str {
        self.texts.iter().find(|t| t.account == account).map_or(&self.text, |t| &t.text)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Stage {
    Draft,
    /// An admin has to say yes.
    Asked,
    Planned,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Progress {
    Waiting,
    /// Noted before posting. It stays when the program stops at that moment.
    Trying,
    Sent,
    Failed,
    /// It may be online. A person has to look, so nothing is posted twice.
    Unclear,
    /// Its time has come, and a person has to post it.
    Due,
}

/// How it went for one account.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Outcome {
    account: u64,
    /// Kept, because the account may be removed later.
    name: String,
    state: Progress,
    /// When to try, or when it was posted.
    at: u64,
    tries: u8,
    link: String,
    problem: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct Picture {
    width: u32,
    height: u32,
    /// Changes with every upload, so browsers don't show the old one.
    version: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Post {
    id: u64,
    created: u64,
    by: String,
    draft: Draft,
    picture: Option<Picture>,
    stage: Stage,
    /// Empty while it waits for a yes means: right after that.
    when: Option<u64>,
    outcomes: Vec<Outcome>,
}

impl Post {
    /// The first attempt ends this.
    fn can_change(&self) -> bool {
        self.outcomes.iter().all(|o| o.state == Progress::Waiting && o.tries == 0)
    }

    fn needs_someone(&self) -> bool {
        self.stage == Stage::Asked || self.outcomes.iter().any(|o| matches!(o.state, Progress::Failed | Progress::Unclear | Progress::Due))
    }

    /// The first line, for lists.
    fn title(&self) -> String {
        let line = self.draft.text.lines().next().unwrap_or("");
        if line.is_empty() { "Picture without text".into() } else if line.chars().count() > 70 { format!("{}…", line.chars().take(70).collect::<String>().trim_end()) } else { line.into() }
    }
}

pub fn create_tables(w: &Writer) -> Result<()> {
    w.0.open_table(SECRETS)?;
    w.0.open_table(PICTURES)?;
    Ok(())
}

/// Viewers see the plan, not unfinished drafts.
fn may_see(user: &User, post: &Post) -> bool {
    post.stage != Stage::Draft || user.role >= Role::Editor
}

fn load(r: &Reader, user: &User, id: u64) -> Result<Post> {
    require(r.get::<Post>(POSTS, id)?.filter(|p| may_see(user, p)), "Post")
}

fn load_all(r: &Reader, user: &User) -> Result<Vec<Post>> {
    let mut posts: Vec<Post> = r.list(POSTS)?;
    posts.retain(|p| may_see(user, p));
    Ok(posts)
}

fn change<T>(app: &App, id: u64, change: impl FnOnce(&Writer, &mut Post) -> Result<T>) -> Result<T> {
    let value = app.db.write(|w| {
        let mut post: Post = require(w.get(POSTS, id)?, "Post")?;
        let value = change(w, &mut post)?;
        w.put(POSTS, id, &post)?;
        Ok(value)
    })?;
    app.apps.posts.wake.notify_one();
    Ok(value)
}

struct Prepared {
    full: Vec<u8>,
    thumb: Vec<u8>,
    width: u32,
    height: u32,
}

/// Shrinks an uploaded picture so that every network takes it.
async fn prepare(bytes: Bytes) -> Result<Prepared> {
    let work = move || {
        let picture = picture::open(&bytes)?;
        let (short, long) = (picture.width().min(picture.height()), picture.width().max(picture.height()));
        if short == 0 || long / short >= 10 {
            return Err("This picture is too long and narrow for the networks".to_owned());
        }
        let thumb = picture::small(&picture, 320);
        let (full, width, height) = picture::fit(picture, 2048, MOST_PICTURE);
        Ok(Prepared { full, thumb, width, height })
    };
    tokio::task::spawn_blocking(work).await.map_err(AppError::internal)?.map_err(AppError::invalid)
}

enum NewPicture {
    Keep,
    Remove,
    Set(Prepared),
}

enum Plan {
    /// As it was.
    Keep,
    Draft,
    At(u64),
    Now,
}

fn clean(accounts: &[Account], draft: Draft) -> Result<Draft> {
    let mut chosen = Vec::new();
    for id in draft.accounts {
        if !accounts.iter().any(|a| a.id == id) { return Err(AppError::invalid("One of the accounts doesn't exist any more")); }
        if !chosen.contains(&id) { chosen.push(id); }
    }
    let mut texts: Vec<Own> = Vec::new();
    for own in draft.texts {
        let text = text(&own.text, "A text", 10_000)?;
        if !text.is_empty() && chosen.contains(&own.account) && !texts.iter().any(|t| t.account == own.account) { texts.push(Own { text, ..own }); }
    }
    Ok(Draft { text: text(&draft.text, "The text", 10_000)?, accounts: chosen, texts, alt: text(&draft.alt, "The description", 1000)? })
}

/// Everything that would make a network refuse it.
fn check(accounts: &[Account], post: &Post) -> Result<()> {
    if post.draft.accounts.is_empty() {
        return Err(AppError::invalid("Choose at least one account"));
    }
    for account in accounts.iter().filter(|a| post.draft.accounts.contains(&a.id)) {
        let text = post.draft.text_for(account.id);
        if text.is_empty() && post.picture.is_none() {
            return Err(AppError::invalid("Write a text or add a picture"));
        }
        let (long, most) = (account.count(text), account.most(post.picture.is_some()));
        if most > 0 && long > most {
            return Err(AppError::invalid(format!("{}: the text has {long} characters, and at most {most} are possible{}", account.name, if post.picture.is_some() { " with a picture" } else { "" })));
        }
        if account.network == Network::Bluesky && text.len() > 3000 {
            return Err(AppError::invalid(format!("{}: the text is too long", account.name)));
        }
    }
    Ok(())
}

/// Puts it in the queue, or asks for a yes first.
fn begin(app: &App, w: &Writer, user: &User, post: &mut Post, when: Option<u64>) -> Result<()> {
    let accounts: Vec<Account> = w.list(ACCOUNTS)?;
    check(&accounts, post)?;
    let now = now_ms();
    if when.is_some_and(|t| t + 60_000 < now) {
        return Err(AppError::invalid("This time is over. Choose a later one"));
    }
    if when.is_some_and(|t| t > now + MOST_DAYS_AHEAD * 86_400_000) {
        return Err(AppError::invalid("Choose a time within the next two years"));
    }
    post.when = when;
    if app.config.posts.approval && user.role < Role::Admin {
        (post.stage, post.outcomes) = (Stage::Asked, vec![]);
        return Ok(());
    }
    let at = when.unwrap_or(now);
    (post.stage, post.when) = (Stage::Planned, Some(at));
    post.outcomes = accounts.into_iter().filter(|a| post.draft.accounts.contains(&a.id))
        .map(|a| Outcome { account: a.id, name: a.name, state: Progress::Waiting, at, tries: 0, link: String::new(), problem: String::new() }).collect();
    Ok(())
}

/// Creates a post, or changes one that isn't online yet. Nothing is saved when something is wrong.
fn save(app: &App, user: &User, id: Option<u64>, draft: Draft, picture: NewPicture, plan: Plan) -> Result<Post> {
    user.need(Role::Editor)?;
    let post = app.db.write(|w| {
        let mut post = match id {
            Some(id) => require(w.get::<Post>(POSTS, id)?, "Post")?,
            None => Post { id: w.next_id(POSTS)?, created: now_ms(), by: user.name.clone(), draft: Draft::default(), picture: None, stage: Stage::Draft, when: None, outcomes: vec![] },
        };
        if !post.can_change() {
            return Err(AppError::conflict("This post is already being published, so it can't be changed"));
        }
        post.draft = clean(&w.list::<Account>(ACCOUNTS)?, draft)?;
        let mut pictures = w.0.open_table(PICTURES)?;
        match picture {
            NewPicture::Keep => {}
            NewPicture::Remove => {
                pictures.retain_in((post.id, 0)..=(post.id, u8::MAX), |_, _| false)?;
                post.picture = None;
            }
            NewPicture::Set(p) => {
                pictures.insert((post.id, FULL), p.full.as_slice())?;
                pictures.insert((post.id, THUMB), p.thumb.as_slice())?;
                post.picture = Some(Picture { width: p.width, height: p.height, version: now_ms() });
            }
        }
        match plan {
            Plan::Keep if post.stage == Stage::Draft => {}
            Plan::Keep => { let when = post.when; begin(app, w, user, &mut post, when)? }
            Plan::Draft => (post.stage, post.outcomes) = (Stage::Draft, vec![]),
            Plan::At(when) => begin(app, w, user, &mut post, Some(when))?,
            Plan::Now => begin(app, w, user, &mut post, None)?,
        }
        if post.stage == Stage::Draft && post.draft.text.is_empty() && post.picture.is_none() {
            return Err(AppError::invalid("Write a text or add a picture"));
        }
        w.put(POSTS, post.id, &post)?;
        Ok(post)
    })?;
    app.apps.posts.wake.notify_one();
    if post.stage == Stage::Asked {
        send::tell(app, "post_waiting", &format!("{} asks to publish: {}", user.name, post.title()), post.id);
    }
    Ok(post)
}

fn approve(app: &App, user: &User, id: u64) -> Result<()> {
    user.need(Role::Admin)?;
    change(app, id, |w, post| {
        if post.stage != Stage::Asked { return Err(AppError::conflict("This post isn't waiting for approval")); }
        let when = post.when;
        begin(app, w, user, post, when)
    })
}

/// Takes it out of the plan.
fn unplan(app: &App, user: &User, id: u64) -> Result<()> {
    user.need(Role::Editor)?;
    change(app, id, |_, post| {
        if !post.can_change() { return Err(AppError::conflict("This post is already being published")); }
        (post.stage, post.outcomes) = (Stage::Draft, vec![]);
        Ok(())
    })
}

/// A new draft with the same text and picture.
fn copy(app: &App, user: &User, id: u64) -> Result<u64> {
    user.need(Role::Editor)?;
    app.db.write(|w| {
        let old: Post = require(w.get(POSTS, id)?, "Post")?;
        let new = w.next_id(POSTS)?;
        let mut pictures = w.0.open_table(PICTURES)?;
        for which in [FULL, THUMB] {
            let bytes = pictures.get((id, which))?.map(|b| b.value().to_vec());
            if let Some(bytes) = bytes { pictures.insert((new, which), bytes.as_slice())?; }
        }
        let accounts: Vec<Account> = w.list(ACCOUNTS)?;
        let mut draft = old.draft;
        draft.accounts.retain(|id| accounts.iter().any(|a| a.id == *id));
        w.put(POSTS, new, &Post { id: new, created: now_ms(), by: user.name.clone(), draft, picture: old.picture, stage: Stage::Draft, when: None, outcomes: vec![] })?;
        Ok(new)
    })
}

fn remove(app: &App, user: &User, id: u64) -> Result<()> {
    user.need(Role::Editor)?;
    app.db.write(|w| {
        let post: Post = require(w.get(POSTS, id)?, "Post")?;
        if post.outcomes.iter().any(|o| o.state == Progress::Trying) { return Err(AppError::conflict("This post is being published right now")); }
        w.0.open_table(PICTURES)?.retain_in((id, 0)..=(id, u8::MAX), |_, _| false)?;
        w.delete(POSTS, id)?;
        Ok(())
    })
}

/// Changes how it went for one account, if it is in one of these states.
fn settle(app: &App, user: &User, id: u64, account: u64, from: &[Progress], then: impl FnOnce(&mut Outcome)) -> Result<()> {
    user.need(Role::Editor)?;
    change(app, id, |_, post| {
        let outcome = require(post.outcomes.iter_mut().find(|o| o.account == account), "Account")?;
        if !from.contains(&outcome.state) { return Err(AppError::conflict("This was already settled")); }
        then(outcome);
        Ok(())
    })
}

fn try_again(app: &App, user: &User, id: u64, account: u64) -> Result<()> {
    settle(app, user, id, account, &[Progress::Failed, Progress::Unclear], |o| (o.state, o.at, o.tries, o.problem) = (Progress::Waiting, now_ms(), 0, String::new()))
}

/// Someone saw it online, or posted it by hand.
fn is_online(app: &App, user: &User, id: u64, account: u64, link: &str) -> Result<()> {
    let link = text(link, "The link", 2000)?;
    if !link.is_empty() { crate::input::check_url(&link)?; }
    settle(app, user, id, account, &[Progress::Due, Progress::Unclear, Progress::Failed], |o| (o.state, o.at, o.link, o.problem) = (Progress::Sent, now_ms(), link, String::new()))
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct NewAccount {
    network: Network,
    name: String,
    server: String,
    handle: String,
    secret: String,
}

/// Signs in once to see that it works, before anything is saved.
async fn connect(app: &App, user: &User, new: &NewAccount) -> Result<Account> {
    user.need(Role::Admin)?;
    let mut account = Account {
        id: 0, network: new.network, name: text(&new.name, "Name", 80)?, server: networks::clean_server(new.network, &new.server)?, handle: text(&new.handle, "Account", 200)?,
        link: String::new(), limit: 0, link_counts: 0,
    };
    let secret = networks::clean_secret(new.network, &new.secret)?;
    let found = networks::look(&app.apps.posts.http, &mut account, &secret).await.map_err(AppError::invalid)?;
    if account.name.is_empty() { account.name = found.chars().take(80).collect(); }
    required(&account.name, "Name", 80)?;
    app.db.write(|w| {
        account.id = w.next_id(ACCOUNTS)?;
        w.0.open_table(SECRETS)?.insert(account.id, secret.as_str())?;
        w.put(ACCOUNTS, account.id, &account)?;
        Ok(account)
    })
}

/// With a new password or token, after the old one stopped working.
async fn reconnect(app: &App, user: &User, id: u64, secret: &str) -> Result<()> {
    user.need(Role::Admin)?;
    let mut account: Account = app.db.read(|r| require(r.get(ACCOUNTS, id)?, "Account"))?;
    let secret = networks::clean_secret(account.network, secret)?;
    networks::look(&app.apps.posts.http, &mut account, &secret).await.map_err(AppError::invalid)?;
    app.db.write(|w| {
        require(w.get::<Account>(ACCOUNTS, id)?, "Account")?;
        w.0.open_table(SECRETS)?.insert(id, secret.as_str())?;
        w.put(ACCOUNTS, id, &account)
    })
}

fn remove_account(app: &App, user: &User, id: u64) -> Result<()> {
    user.need(Role::Admin)?;
    app.db.write(|w| {
        let mut posts: Vec<Post> = w.list(POSTS)?;
        posts.retain(|p| p.draft.accounts.contains(&id));
        let busy = |p: &&Post| p.stage == Stage::Asked || p.outcomes.iter().any(|o| o.account == id && matches!(o.state, Progress::Waiting | Progress::Trying | Progress::Due));
        match posts.iter().filter(busy).count() {
            0 => {}
            1 => return Err(AppError::conflict("A planned post uses this account. Change it first")),
            n => return Err(AppError::conflict(format!("{n} planned posts use this account. Change them first"))),
        }
        for mut post in posts.into_iter().filter(|p| p.stage == Stage::Draft) {
            post.draft.accounts.retain(|a| *a != id);
            w.put(POSTS, post.id, &post)?;
        }
        w.0.open_table(SECRETS)?.remove(id)?;
        require(w.delete(ACCOUNTS, id)?.then_some(()), "Account")
    })
}

/// "09:30" on this day, in the client's time zone.
fn moment(app: &App, day: &str, time: &str) -> Result<u64> {
    let day = Date::parse(day).ok_or_else(|| AppError::invalid("Choose a day"))?;
    let time = time.trim().split_once(':').and_then(|(h, m)| Some((h.parse::<u64>().ok()?, m.get(..2)?.parse::<u64>().ok()?))).filter(|(h, m)| *h < 24 && *m < 60);
    let (hours, minutes) = time.ok_or_else(|| AppError::invalid("Choose a time"))?;
    Ok(day.start_ms(&app.config) + (hours * 60 + minutes) * 60_000)
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Sent {
    #[serde(flatten)]
    draft: Draft,
    /// "2026-12-24" and "09:30". Without them the plan stays as it was.
    day: String,
    time: String,
    now: bool,
}

impl Sent {
    fn plan(&self, app: &App) -> Result<Plan> {
        Ok(if self.now { Plan::Now } else if self.day.is_empty() && self.time.is_empty() { Plan::Keep } else { Plan::At(moment(app, &self.day, &self.time)?) })
    }
}

async fn api_list(State(app): State<App>, user: User) -> Result<Json<Vec<Post>>> {
    app.db.read(|r| load_all(r, &user)).map(Json)
}

async fn api_add(State(app): State<App>, user: User, Json(sent): Json<Sent>) -> Result<Json<Post>> {
    let plan = sent.plan(&app)?;
    save(&app, &user, None, sent.draft, NewPicture::Keep, plan).map(Json)
}

async fn api_show(State(app): State<App>, user: User, Path(id): Path<u64>) -> Result<Json<Post>> {
    app.db.read(|r| load(r, &user, id)).map(Json)
}

async fn api_update(State(app): State<App>, user: User, Path(id): Path<u64>, Json(sent): Json<Sent>) -> Result<Json<Post>> {
    let plan = sent.plan(&app)?;
    save(&app, &user, Some(id), sent.draft, NewPicture::Keep, plan).map(Json)
}

async fn api_remove(State(app): State<App>, user: User, Path(id): Path<u64>) -> Result<Json<Value>> {
    remove(&app, &user, id)?;
    Ok(Json(json!({ "deleted": id })))
}

/// The body is the picture itself.
async fn api_picture(State(app): State<App>, user: User, Path(id): Path<u64>, body: Bytes) -> Result<Json<Post>> {
    user.need(Role::Editor)?;
    let post = app.db.read(|r| load(r, &user, id))?;
    save(&app, &user, Some(id), post.draft, NewPicture::Set(prepare(body).await?), Plan::Keep).map(Json)
}

async fn api_approve(State(app): State<App>, user: User, Path(id): Path<u64>) -> Result<Json<Post>> {
    approve(&app, &user, id)?;
    app.db.read(|r| load(r, &user, id)).map(Json)
}

async fn api_unplan(State(app): State<App>, user: User, Path(id): Path<u64>) -> Result<Json<Post>> {
    unplan(&app, &user, id)?;
    app.db.read(|r| load(r, &user, id)).map(Json)
}

async fn api_accounts(State(app): State<App>, user: User) -> Result<Json<Vec<Account>>> {
    user.need(Role::Editor)?;
    app.db.read(|r| r.list(ACCOUNTS)).map(Json)
}

async fn api_connect(State(app): State<App>, user: User, Json(new): Json<NewAccount>) -> Result<Json<Account>> {
    connect(&app, &user, &new).await.map(Json)
}

async fn api_disconnect(State(app): State<App>, user: User, Path(id): Path<u64>) -> Result<Json<Value>> {
    remove_account(&app, &user, id)?;
    Ok(Json(json!({ "deleted": id })))
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/posts", get(api_list).post(api_add))
        .route("/api/posts/{id}", get(api_show).put(api_update).delete(api_remove))
        .route("/api/posts/{id}/picture", put(api_picture))
        .route("/api/posts/{id}/approve", post(api_approve))
        .route("/api/posts/{id}/unplan", post(api_unplan))
        .route("/api/posts/accounts", get(api_accounts).post(api_connect))
        .route("/api/posts/accounts/{id}", axum::routing::delete(api_disconnect))
        .merge(pages::routes())
        .layer(DefaultBodyLimit::max(MOST_UPLOAD))
}
