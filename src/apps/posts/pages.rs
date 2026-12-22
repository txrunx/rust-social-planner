//! Pages for social posts.

use super::*;
use crate::clock::{clock, time};
use crate::date::MONTHS;
use crate::ui::{badge, confirm, error_text, field, heading, Page, PageResult, Visitor};
use axum::extract::multipart::{Multipart, MultipartError};
use axum::extract::Query;
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Redirect, Response};
use axum::Form;
use maud::{html, Markup};
use std::collections::BTreeMap;

pub const MENU: (&str, &str, Role) = ("/posts", "Social posts", Role::Viewer);
const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
const MOST_SHOWN: usize = 100;

fn page<'a>(title: &'a str, refresh_secs: Option<u32>) -> Page<'a> {
    Page { title, current: "/posts", refresh_secs }
}

/// "UTC+05:30"
fn zone(app: &App) -> String {
    let minutes = app.config.client.utc_offset.0;
    if minutes == 0 { "UTC".into() } else { format!("UTC{}{:02}:{:02}", if minutes < 0 { "-" } else { "+" }, minutes.abs() / 60, minutes.abs() % 60) }
}

fn state_badge(outcome: &Outcome) -> Markup {
    match outcome.state {
        Progress::Waiting if outcome.tries > 0 => badge("retry", "…", "Tries again"),
        Progress::Waiting => badge("", "■", "Planned"),
        Progress::Trying => badge("retry", "…", "Being posted"),
        Progress::Sent => badge("up", "✓", "Posted"),
        Progress::Failed => badge("down", "!", "Not posted"),
        Progress::Unclear => badge("down", "?", "Please check"),
        Progress::Due => badge("retry", "!", "Post it by hand"),
    }
}

/// One badge for the whole post.
fn post_badge(post: &Post) -> Markup {
    let worst = [Progress::Unclear, Progress::Failed, Progress::Due, Progress::Trying, Progress::Waiting, Progress::Sent].into_iter().find_map(|s| post.outcomes.iter().find(|o| o.state == s));
    match (post.stage, worst) {
        (Stage::Draft, _) => badge("", "✎", "Draft"),
        (Stage::Asked, _) => badge("retry", "?", "To approve"),
        (Stage::Planned, Some(outcome)) => state_badge(outcome),
        (Stage::Planned, None) => html! {},
    }
}

fn around(app: &App, user: &User, title: &str, posts: &[Post], refresh: Option<u32>, body: Markup) -> Markup {
    let edits = user.role >= Role::Editor;
    let count = |f: &dyn Fn(&Post) -> bool| posts.iter().filter(|p| f(p)).count();
    let (drafts, todo) = (count(&|p| p.stage == Stage::Draft), count(&Post::needs_someone));
    let tab = |path: &str, name: &str, number: usize| html! { a href=(path) aria-current=[(title == name).then_some("page")] { (name) @if number > 0 { " (" (number) ")" } } };
    page("Social posts", refresh).show(app, user, html! {
        (heading("Social posts", "Write once, choose the time, publish everywhere", html! { div class="row" {
            @if user.role == Role::Admin { a class="btn" href="/posts/accounts" { "Accounts" } }
            @if edits { a class="btn primary" href="/posts/new" { "New post" } }
        } }))
        div class="row between" { div class="tabs" { (tab("/posts", "Calendar", 0)) @if edits { (tab("/posts/drafts", "Drafts", drafts)) } (tab("/posts/todo", "To do", todo)) (tab("/posts/done", "Posted", 0)) } }
        (body)
    })
}

/// Pages that show something moving load again by themselves.
fn refresh(posts: &[Post]) -> Option<u32> {
    let now = now_ms();
    posts.iter().any(|p| p.outcomes.iter().any(|o| o.state == Progress::Trying || (o.state == Progress::Waiting && o.tries == 0 && o.at <= now + 5000))).then_some(3)
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Chosen {
    month: String,
    day: String,
}

async fn calendar(State(app): State<App>, Visitor(user): Visitor, Query(chosen): Query<Chosen>) -> PageResult {
    let (posts, accounts) = app.db.read(|r| Ok((load_all(r, &user)?, r.list::<Account>(ACCOUNTS)?)))?;
    let today = Date::today(&app.config);
    let first = Date::parse(&format!("{}-01", chosen.month)).unwrap_or(today).month_start();
    let mut days: BTreeMap<Date, Vec<&Post>> = BTreeMap::new();
    for post in &posts {
        if let Some(when) = post.when.filter(|_| post.stage != Stage::Draft) { days.entry(Date::at(&app.config, when)).or_default().push(post); }
    }
    days.values_mut().for_each(|d| d.sort_by_key(|p| p.when));
    let key = |d: Date| d.iso()[..7].to_owned();
    let edits = user.role >= Role::Editor;
    let cells: Vec<Date> = (0..42).map(|i| first.minus_days(first.weekday() as u32).plus_days(i)).collect();
    let weeks = cells.chunks(7).filter(|week| week.iter().any(|d| d.same_month(first)));
    let is_empty = !days.keys().any(|d| d.same_month(first));
    Ok(around(&app, &user, "Calendar", &posts, refresh(&posts), html! {
        @if accounts.is_empty() && user.role == Role::Admin { div class="card" { h2 { "Connect an account first" } p class="muted" { "Then posts can be planned for it." } br; a class="btn primary" href="/posts/accounts" { "Connect an account" } } }
        div class="row between" {
            div class="row" {
                a class="btn" href={ "/posts?month=" (key(first.minus_days(1))) } aria-label="Month before" { "←" }
                b { (MONTHS[first.parts().1 - 1]) " " (first.parts().0) }
                a class="btn" href={ "/posts?month=" (key(first.plus_days(31))) } aria-label="Month after" { "→" }
            }
            span class="muted small" { "Times in " (zone(&app)) }
        }
        div class="plan" {
            @for name in DAYS { div class="plan-name" { (name) } }
            @for week in weeks { @for day in week {
                @let here = days.get(day);
                div class={ "plan-day" @if !day.same_month(first) { " other" } @if *day == today { " today" } @if *day < today { " past" } @if here.is_none() || !day.same_month(first) { " no-posts" } } {
                    div class="plan-date" { span { (day.parts().2) } span class="phone-only" { " " (MONTHS[day.parts().1 - 1]) ", " (DAYS[day.weekday()]) }
                        @if edits && *day >= today { a href={ "/posts/new?day=" (day.iso()) } aria-label={ "New post on " (day) } { "+" } } }
                    @for post in here.into_iter().flatten() { a class="plan-post" href={ "/posts/" (post.id) } {
                        span class="small" { b { (post.when.map_or_else(String::new, |w| clock(&app.config, w))) } " " (post_badge(post)) }
                        @if let Some(picture) = post.picture { img src={ "/posts/" (post.id) "/small?v=" (picture.version) } alt="" loading="lazy"; }
                        span class="plan-text" { (post.title()) }
                    } }
                }
            } }
        }
        @if is_empty { p class="muted phone-only" { "Nothing is planned in this month." } }
    }))
}

fn names(accounts: &[Account], post: &Post) -> String {
    let name = |id: &u64| accounts.iter().find(|a| a.id == *id).map(|a| a.name.clone()).or_else(|| post.outcomes.iter().find(|o| o.account == *id).map(|o| o.name.clone()));
    post.draft.accounts.iter().filter_map(name).collect::<Vec<_>>().join(", ")
}

fn row(app: &App, accounts: &[Account], post: &Post) -> Markup {
    html! { div class="card post-row" {
        @if let Some(picture) = post.picture { img src={ "/posts/" (post.id) "/small?v=" (picture.version) } alt="" loading="lazy"; }
        div {
            div class="row between" { h2 { a href={ "/posts/" (post.id) } { (post.title()) } } (post_badge(post)) }
            p class="muted small" { @if let Some(when) = post.when { (time(&app.config, when)) } @else { "No time yet" } @if !post.draft.accounts.is_empty() { ", " (names(accounts, post)) } }
        }
    } }
}

fn list(app: &App, user: &User, title: &str, empty: &str, keep: impl Fn(&Post) -> bool) -> PageResult {
    let (posts, accounts) = app.db.read(|r| Ok((load_all(r, user)?, r.list::<Account>(ACCOUNTS)?)))?;
    let mut shown: Vec<&Post> = posts.iter().filter(|p| keep(p)).collect();
    shown.sort_by_key(|p| std::cmp::Reverse((p.when.unwrap_or(p.created), p.id)));
    Ok(around(app, user, title, &posts, refresh(&posts), html! {
        @if shown.is_empty() { div class="card" { p class="muted" { (empty) } } }
        @for post in shown.iter().take(MOST_SHOWN) { (row(app, &accounts, post)) }
        @if shown.len() > MOST_SHOWN { p class="muted small" { "These are the newest " (MOST_SHOWN) " of " (shown.len()) ". The calendar has all of them." } }
    }))
}

async fn drafts(State(app): State<App>, Visitor(user): Visitor) -> PageResult {
    user.need(Role::Editor)?;
    list(&app, &user, "Drafts", "No drafts.", |p| p.stage == Stage::Draft)
}

async fn todo(State(app): State<App>, Visitor(user): Visitor) -> PageResult {
    list(&app, &user, "To do", "Nothing to do. Posts that need a yes, a look or a hand appear here.", Post::needs_someone)
}

async fn done(State(app): State<App>, Visitor(user): Visitor) -> PageResult {
    list(&app, &user, "Posted", "Nothing was posted yet.", |p| p.outcomes.iter().any(|o| o.state == Progress::Sent))
}

/// What was typed, so nothing is lost when something is wrong.
#[derive(Default)]
struct Typed {
    draft: Draft,
    day: String,
    time: String,
    action: String,
    no_picture: bool,
    file: Option<Bytes>,
}

impl Typed {
    fn of(app: &App, post: &Post) -> Self {
        let (day, time) = post.when.map_or_else(Default::default, |w| (Date::at(&app.config, w).iso(), clock(&app.config, w)));
        Self { draft: post.draft.clone(), day, time, ..Self::default() }
    }

    async fn read(mut form: Multipart) -> Result<Self> {
        let mut typed = Self::default();
        while let Some(part) = form.next_field().await.map_err(upload_error)? {
            let name = part.name().unwrap_or("").to_owned();
            if name == "picture" {
                typed.file = Some(part.bytes().await.map_err(upload_error)?).filter(|b| !b.is_empty());
                continue;
            }
            let value = part.text().await.map_err(upload_error)?;
            match name.as_str() {
                "text" => typed.draft.text = value,
                "alt" => typed.draft.alt = value,
                "day" => typed.day = value,
                "time" => typed.time = value,
                "action" => typed.action = value,
                "no_picture" => typed.no_picture = true,
                "account" => typed.draft.accounts.extend(value.parse::<u64>()),
                _ => if let Some(account) = name.strip_prefix("text-").and_then(|n| n.parse().ok()) { typed.draft.texts.push(Own { account, text: value }); },
            }
        }
        Ok(typed)
    }
}

fn upload_error(e: MultipartError) -> AppError {
    if e.status() == StatusCode::PAYLOAD_TOO_LARGE {
        AppError::invalid(format!("The picture is larger than {} MB", MOST_UPLOAD / 1024 / 1024))
    } else {
        AppError::invalid("The upload was interrupted. Please try again")
    }
}

fn form_page(app: &App, user: &User, old: Option<&Post>, typed: &Typed, error: &str) -> PageResult {
    let accounts: Vec<Account> = app.db.read(|r| r.list(ACCOUNTS))?;
    let title = if old.is_some() { "Edit post" } else { "New post" };
    let picture = old.and_then(|p| p.picture.map(|picture| (p.id, picture)));
    let own = |id: u64| typed.draft.texts.iter().find(|t| t.account == id).map_or("", |t| &t.text);
    let asks = app.config.posts.approval && user.role < Role::Admin;
    let limit = |a: &Account| match a.network {
        Network::Hand => "Posted by hand".to_owned(),
        Network::Telegram => format!("{} characters, {} with a picture", a.most(false), a.most(true)),
        _ => format!("{} characters", a.limit),
    };
    Ok(page(title, None).show(app, user, html! {
        (heading(title, "", html! {}))
        form method="post" enctype="multipart/form-data" class="card narrow" {
            label { "Text" textarea class="post-text" name="text" rows="7" { (typed.draft.text) } }
            fieldset { legend { "Where" }
                @if accounts.is_empty() { p class="muted small" { "No account is connected yet. " @if user.role == Role::Admin { a href="/posts/accounts" { "Connect one" } ", or save this as a draft." } @else { "An admin can connect one. You can save drafts until then." } } }
                @for a in &accounts { label class="check" { input type="checkbox" name="account" value=(a.id) checked[typed.draft.accounts.contains(&a.id)]; span { (a.name) " " span class="muted small" { (limit(a)) } } } }
            }
            @if accounts.len() > 1 { details open[!typed.draft.texts.iter().all(|t| t.text.trim().is_empty())] { summary { "Different text for some accounts" } br;
                @for a in &accounts { label { (a.name) span class="muted small" { "Empty means the text above" } textarea name={ "text-" (a.id) } rows="3" { (own(a.id)) } } }
            } br; }
            @if let Some((id, picture)) = picture { img class="post-picture" src={ "/posts/" (id) "/small?v=" (picture.version) } alt="The picture now"; label class="check" { input type="checkbox" name="no_picture" checked[typed.no_picture]; span { "Remove this picture" } } }
            label { @if picture.is_some() { "Another picture" } @else { "Picture" } span class="muted small" { "Optional. JPG or PNG up to " (MOST_UPLOAD / 1024 / 1024 - 1) " MB. It's shrunk to fit, and the place where it was taken is removed." } input type="file" name="picture" accept="image/jpeg,image/png"; }
            (field("What the picture shows", "alt", &typed.draft.alt).hint("For people who can't see it. Bluesky, Mastodon and Discord pass it on").optional())
            div class="inline" {
                (field("Day", "day", &typed.day).date().optional())
                label { "Time (" (zone(app)) ")" input type="time" name="time" value=(typed.time); }
            }
            (error_text(error))
            @if !error.is_empty() && typed.file.is_some() { p class="muted small" { "Please choose the picture again." } br; }
            div class="row" {
                // The first button is the one that the enter key uses.
                button class="btn primary" name="action" value="plan" { @if asks { "Ask to publish" } @else { "Plan" } }
                button class="btn" name="action" value="now" { @if asks { "Ask to publish right away" } @else { "Post now" } }
                button class="btn" name="action" value="draft" { "Save as draft" }
                a class="btn" href=(old.map_or_else(|| "/posts".to_owned(), |p| format!("/posts/{}", p.id))) { "Cancel" }
            }
        }
    }))
}

async fn new_page(State(app): State<App>, Visitor(user): Visitor, Query(chosen): Query<Chosen>) -> PageResult {
    user.need(Role::Editor)?;
    let accounts: Vec<Account> = app.db.read(|r| r.list(ACCOUNTS))?;
    let draft = Draft { accounts: accounts.iter().map(|a| a.id).collect(), ..Draft::default() };
    let day = Date::parse(&chosen.day).map_or_else(String::new, Date::iso);
    form_page(&app, &user, None, &Typed { draft, day, ..Typed::default() }, "")
}

async fn edit_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    user.need(Role::Editor)?;
    let post = app.db.read(|r| load(r, &user, id))?;
    if !post.can_change() { return Err(AppError::conflict("This post is already being published, so it can't be changed").into()) }
    form_page(&app, &user, Some(&post), &Typed::of(&app, &post), "")
}

async fn form_send(app: App, user: User, id: Option<u64>, form: Multipart) -> PageResult<Response> {
    user.need(Role::Editor)?;
    let old = id.map(|id| app.db.read(|r| load(r, &user, id))).transpose()?;
    let (typed, result) = match Typed::read(form).await {
        Err(e) => (old.as_ref().map(|p| Typed::of(&app, p)).unwrap_or_default(), Err(e)),
        Ok(typed) => { let result = save_typed(&app, &user, id, &typed).await; (typed, result) }
    };
    Ok(match result {
        Ok(post) => Redirect::to(&format!("/posts/{}", post.id)).into_response(),
        Err(e) if e.status == StatusCode::UNPROCESSABLE_ENTITY => (e.status, form_page(&app, &user, old.as_ref(), &typed, &e.message)?).into_response(),
        Err(e) => return Err(e.into()),
    })
}

async fn save_typed(app: &App, user: &User, id: Option<u64>, typed: &Typed) -> Result<Post> {
    let plan = match typed.action.as_str() {
        "draft" => Plan::Draft,
        "now" => Plan::Now,
        _ => Plan::At(moment(app, &typed.day, &typed.time)?),
    };
    let picture = match &typed.file {
        Some(bytes) => NewPicture::Set(prepare(bytes.clone()).await?),
        None if typed.no_picture => NewPicture::Remove,
        None => NewPicture::Keep,
    };
    save(app, user, id, typed.draft.clone(), picture, plan)
}

async fn new_send(State(app): State<App>, Visitor(user): Visitor, form: Multipart) -> PageResult<Response> {
    form_send(app, user, None, form).await
}

async fn edit_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>, form: Multipart) -> PageResult<Response> {
    form_send(app, user, Some(id), form).await
}

fn outcome_card(app: &App, user: &User, post: &Post, outcome: &Outcome) -> Markup {
    let here = format!("/posts/{}/{}", post.id, outcome.account);
    let text = post.draft.text_for(outcome.account);
    html! { div class="card" {
        div class="row between" { h2 { (outcome.name) } (state_badge(outcome)) }
        @if text != post.draft.text { p class="pre" { (text) } br; }
        @if !outcome.problem.is_empty() { p class="error" { (outcome.problem) } }
        @match outcome.state {
            Progress::Sent => p class="muted small" { (time(&app.config, outcome.at)) @if !outcome.link.is_empty() { ". " a href=(outcome.link) target="_blank" rel="noopener noreferrer" { "Open the post" } } },
            Progress::Waiting if outcome.tries > 0 => p class="muted small" { "Next try at " (clock(&app.config, outcome.at)) },
            _ => {}
        }
        @if user.role >= Role::Editor { @match outcome.state {
            Progress::Due => {
                p { "Copy the text" @if post.picture.is_some() { ", save the picture" } " and post it." } br;
                @if !text.is_empty() { p class="pre copy by-hand" { (text) } br; }
                @if post.picture.is_some() { p { a class="btn" href={ "/posts/" (post.id) "/full" } download="picture.jpg" { "Save the picture" } } br; }
                form method="post" action={ (here) "/online" } { (field("Link to the post", "link", "").optional()) button class="btn primary" { "I posted it" } }
            }
            Progress::Unclear => {
                p { "Look on the network. It may be online." } br;
                div class="row" {
                    form method="post" action={ (here) "/online" } { button class="btn" { "It is online" } }
                    form method="post" action={ (here) "/again" } { button class="btn" { "It isn't. Post it" } }
                }
            }
            Progress::Failed => form method="post" action={ (here) "/again" } { button class="btn" { "Try again" } },
            _ => {}
        } }
    } }
}

async fn show_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    let (post, accounts) = app.db.read(|r| Ok((load(r, &user, id)?, r.list::<Account>(ACCOUNTS)?)))?;
    let here = format!("/posts/{id}");
    let edits = user.role >= Role::Editor;
    let act = |name: &str, label: &str, class: &str| html! { form method="post" action={ (here) "/" (name) } { button class={ "btn " (class) } { (label) } } };
    let when = match (post.stage, post.when) {
        (Stage::Draft, _) => "Not planned".to_owned(),
        (_, Some(when)) => time(&app.config, when),
        (_, None) => "Right after a yes".to_owned(),
    };
    Ok(page("Post", refresh(std::slice::from_ref(&post))).show(&app, &user, html! {
        (heading("Post", &when, html! { div class="row" {
            @if edits && post.can_change() { a class="btn primary" href={ (here) "/edit" } { "Edit" } }
            a class="btn" href="/posts" { "Back" }
        } }))
        div class="beside wide-side" {
            div class="card" {
                @if let Some(picture) = post.picture { img class="post-picture" src={ (here) "/full?v=" (picture.version) } alt=(post.draft.alt); }
                p class="pre" { (post.draft.text) }
                @if !post.draft.alt.is_empty() && post.picture.is_some() { br; p class="muted small" { "The picture shows: " (post.draft.alt) } }
                br; p class="muted small" { "Written by " (post.by) }
            }
            div {
                @if post.stage == Stage::Asked { div class="card" { p { (post_badge(&post)) } @if user.role == Role::Admin { br; div class="row" { (act("approve", "Yes, publish it", "primary")) (act("unplan", "Back to the drafts", "")) } } @else { p class="muted small" { "An admin has to say yes." } } } }
                @if post.outcomes.is_empty() {
                    @for a in accounts.iter().filter(|a| post.draft.accounts.contains(&a.id)) { @let text = post.draft.text_for(a.id); div class="card" { h2 { (a.name) }
                        @if text != post.draft.text { p class="pre" { (text) } br; }
                        p class="muted small" { (a.count(text)) @if a.most(false) > 0 { " of " (a.most(post.picture.is_some())) } " characters" } } }
                }
                @for outcome in &post.outcomes { (outcome_card(&app, &user, &post, outcome)) }
                @if edits { div class="row" {
                    (act("copy", "Use again", ""))
                    @if post.stage == Stage::Planned && post.can_change() { (act("unplan", "Don't publish", "")) }
                    a class="btn danger" href={ (here) "/delete" } { "Delete" }
                } }
            }
        }
    }))
}

async fn approve_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Redirect> {
    approve(&app, &user, id)?;
    Ok(Redirect::to(&format!("/posts/{id}")))
}

async fn unplan_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Redirect> {
    unplan(&app, &user, id)?;
    Ok(Redirect::to(&format!("/posts/{id}")))
}

async fn copy_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Redirect> {
    Ok(Redirect::to(&format!("/posts/{}/edit", copy(&app, &user, id)?)))
}

async fn again_send(State(app): State<App>, Visitor(user): Visitor, Path((id, account)): Path<(u64, u64)>) -> PageResult<Redirect> {
    try_again(&app, &user, id, account)?;
    Ok(Redirect::to(&format!("/posts/{id}")))
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct LinkForm {
    link: String,
}

async fn online_send(State(app): State<App>, Visitor(user): Visitor, Path((id, account)): Path<(u64, u64)>, Form(form): Form<LinkForm>) -> PageResult<Redirect> {
    is_online(&app, &user, id, account, &form.link)?;
    Ok(Redirect::to(&format!("/posts/{id}")))
}

async fn delete_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    user.need(Role::Editor)?;
    let post = app.db.read(|r| load(r, &user, id))?;
    let text = if post.outcomes.iter().any(|o| o.state == Progress::Sent) { "It's deleted here, but stays on the networks. To remove it there, open it and delete it yourself." } else { "It won't be published. This can't be undone." };
    Ok(page("Delete post", None).show(&app, &user, confirm("Delete this post?", text, "Delete", &format!("/posts/{id}"))))
}

async fn delete_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Redirect> {
    remove(&app, &user, id)?;
    Ok(Redirect::to("/posts"))
}

fn picture_file(app: &App, user: &User, id: u64, which: u8) -> PageResult<Response> {
    let bytes = app.db.read(|r| { load(r, user, id)?; require(r.0.open_table(PICTURES)?.get((id, which))?.map(|b| b.value().to_vec()), "Picture") })?;
    Ok(([(header::CONTENT_TYPE, "image/jpeg")], bytes).into_response())
}

async fn full(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Response> {
    picture_file(&app, &user, id, FULL)
}

async fn thumb(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Response> {
    picture_file(&app, &user, id, THUMB)
}

async fn accounts_page(State(app): State<App>, Visitor(user): Visitor) -> PageResult {
    user.need(Role::Admin)?;
    let accounts: Vec<Account> = app.db.read(|r| r.list(ACCOUNTS))?;
    Ok(page("Accounts", None).show(&app, &user, html! {
        (heading("Accounts", "Where posts are published", html! { a class="btn" href="/posts" { "Back to the calendar" } }))
        @for a in &accounts { div class="card row between" {
            div { h2 { (a.name) } p class="muted small" { (a.network.name()) @if !a.handle.is_empty() { ", " (a.handle) } } }
            div class="row" {
                @if a.network != Network::Hand { a class="btn" href={ "/posts/accounts/" (a.id) "/again" } { "New password" } }
                a class="btn danger" href={ "/posts/accounts/" (a.id) "/remove" } { "Remove" }
            }
        } }
        h2 { "Connect another one" } br;
        div class="halves" { @for (network, text) in [
            (Network::Bluesky, "Posts by itself. You need an app password."), (Network::Mastodon, "Posts by itself, on any Mastodon server. You need an access token."),
            (Network::Telegram, "Posts by itself in a channel or group. You need a bot."), (Network::Discord, "Posts by itself in a channel. You need a webhook."),
            (Network::Hand, "For Instagram, Facebook, LinkedIn, X, TikTok and others. You get a reminder with the text and picture ready."),
        ] { div class="card" { h2 { (network.name()) } p class="muted" { (text) } br; a class="btn" href={ "/posts/accounts/new/" (network.key()) } { "Connect" } } } }
    }))
}

fn secret_field(network: Network) -> Markup {
    let (label, hint) = match network {
        Network::Bluesky => ("App password", "On Bluesky: Settings, Privacy and security, App passwords. Don't use your normal password"),
        Network::Mastodon => ("Access token", "On your server: Preferences, Development, New application, with read:accounts, write:statuses and write:media"),
        Network::Telegram => ("Bot token", "Write to @BotFather on Telegram to create a bot. Then make the bot an admin of your channel"),
        Network::Discord => ("Webhook address", "On Discord: channel settings, Integrations, Webhooks, Copy webhook URL"),
        Network::Hand => return html! {},
    };
    html! { (field(label, "secret", "").hint(hint).password("off")) }
}

fn connect_form(app: &App, user: &User, typed: &NewAccount, error: &str) -> Markup {
    let network = typed.network;
    let title = if network == Network::Hand { "Remind me to post by hand".to_owned() } else { format!("Connect {}", network.name()) };
    page("Accounts", None).show(app, user, html! {
        (heading(&title, "", html! {}))
        form method="post" class="card narrow" {
            @match network {
                Network::Bluesky => { (field("Account", "handle", &typed.handle).hint("Like harborbikes.bsky.social")) }
                Network::Mastodon => { (field("Server", "server", &typed.server).hint("Like mastodon.social")) }
                Network::Telegram => { (field("Channel", "handle", &typed.handle).hint("Like @harborbikes, or the number of a private one")) }
                Network::Discord | Network::Hand => {}
            }
            (secret_field(network))
            @if network == Network::Hand { (field("Name", "name", &typed.name).hint("Like \"Instagram harborbikes\"")) } @else { (field("Name", "name", &typed.name).hint("How your team calls it. Empty is fine").optional()) }
            (error_text(error))
            div class="row" { button class="btn primary" { @if network == Network::Hand { "Add" } @else { "Connect" } } a class="btn" href="/posts/accounts" { "Cancel" } }
        }
    })
}

fn network(key: &str) -> Result<Network> {
    require(Network::ALL.into_iter().find(|n| n.key() == key), "Network")
}

async fn connect_page(State(app): State<App>, Visitor(user): Visitor, Path(key): Path<String>) -> PageResult {
    user.need(Role::Admin)?;
    Ok(connect_form(&app, &user, &NewAccount { network: network(&key)?, ..NewAccount::default() }, ""))
}

async fn connect_send(State(app): State<App>, Visitor(user): Visitor, Path(key): Path<String>, Form(form): Form<NewAccount>) -> PageResult<Response> {
    let new = NewAccount { network: network(&key)?, ..form };
    Ok(match connect(&app, &user, &new).await {
        Ok(_) => Redirect::to("/posts/accounts").into_response(),
        Err(e) if e.status == StatusCode::UNPROCESSABLE_ENTITY => (e.status, connect_form(&app, &user, &new, &e.message)).into_response(),
        Err(e) => return Err(e.into()),
    })
}

#[derive(Deserialize)]
struct SecretForm {
    secret: String,
}

fn again_form(app: &App, user: &User, id: u64, error: &str) -> PageResult {
    user.need(Role::Admin)?;
    let account: Account = app.db.read(|r| require(r.get(ACCOUNTS, id)?, "Account"))?;
    Ok(page("Accounts", None).show(app, user, html! {
        (heading(&account.name, "Use this when the old password or token stopped working", html! {}))
        form method="post" class="card narrow" { (secret_field(account.network)) (error_text(error)) div class="row" { button class="btn primary" { "Save" } a class="btn" href="/posts/accounts" { "Cancel" } } }
    }))
}

async fn secret_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    again_form(&app, &user, id, "")
}

async fn secret_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>, Form(form): Form<SecretForm>) -> PageResult<Response> {
    Ok(match reconnect(&app, &user, id, &form.secret).await {
        Ok(()) => Redirect::to("/posts/accounts").into_response(),
        Err(e) if e.status == StatusCode::UNPROCESSABLE_ENTITY => (e.status, again_form(&app, &user, id, &e.message)?).into_response(),
        Err(e) => return Err(e.into()),
    })
}

async fn remove_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    user.need(Role::Admin)?;
    let account: Account = app.db.read(|r| require(r.get(ACCOUNTS, id)?, "Account"))?;
    Ok(page("Accounts", None).show(&app, &user, confirm(&format!("Remove {}?", account.name), "Its password or token is deleted here. Posts that are online stay online.", "Remove", "/posts/accounts")))
}

async fn remove_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Redirect> {
    remove_account(&app, &user, id)?;
    Ok(Redirect::to("/posts/accounts"))
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/posts", get(calendar))
        .route("/posts/drafts", get(drafts))
        .route("/posts/todo", get(todo))
        .route("/posts/done", get(done))
        .route("/posts/new", get(new_page).post(new_send))
        .route("/posts/{id}", get(show_page))
        .route("/posts/{id}/edit", get(edit_page).post(edit_send))
        .route("/posts/{id}/approve", post(approve_send))
        .route("/posts/{id}/unplan", post(unplan_send))
        .route("/posts/{id}/copy", post(copy_send))
        .route("/posts/{id}/delete", get(delete_page).post(delete_send))
        .route("/posts/{id}/full", get(full))
        .route("/posts/{id}/small", get(thumb))
        .route("/posts/{id}/{account}/again", post(again_send))
        .route("/posts/{id}/{account}/online", post(online_send))
        .route("/posts/accounts", get(accounts_page))
        .route("/posts/accounts/new/{network}", get(connect_page).post(connect_send))
        .route("/posts/accounts/{id}/again", get(secret_page).post(secret_send))
        .route("/posts/accounts/{id}/remove", get(remove_page).post(remove_send))
}
