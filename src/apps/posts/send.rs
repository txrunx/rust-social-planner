//! Publishes posts when their time comes.

use super::networks::{Job, Problem};
use super::*;
use std::time::Duration;
use tokio::sync::Notify;

/// Minutes until the next try. All of them are over before Mastodon forgets the key that stops doubles, after an hour.
const WAITS: [u64; 4] = [1, 5, 15, 30];
/// Later than this it isn't posted by itself. Nobody wants the Christmas offer in January.
const TOO_LATE: u64 = 6 * 3_600_000;

pub struct Engine {
    pub http: reqwest::Client,
    pub wake: Notify,
}

impl Engine {
    pub fn new() -> std::result::Result<Self, String> {
        let http = crate::web::builder()
            // A redirect could carry a password to another server.
            .redirect(reqwest::redirect::Policy::none()).timeout(Duration::from_secs(60)).build().map_err(|e| format!("cannot start the HTTP client: {e}"))?;
        Ok(Self { http, wake: Notify::new() })
    }
}

/// Tells the team through the alerts, with a link when the address of this site is known.
pub fn tell(app: &App, event: &'static str, text: &str, post: u64) {
    let site = &app.config.server.site;
    let link = if site.is_empty() { String::new() } else { format!(" {site}/posts/{post}") };
    crate::alerts::send(app, event, format!("{text}{link}"));
}

enum Step {
    /// Nothing is due.
    Rest,
    /// Settled without posting.
    Settled { post: u64, event: &'static str, news: String },
    Publish(Box<Work>),
}

struct Work {
    post: Post,
    account: Account,
    secret: String,
    picture: Option<Vec<u8>>,
}

/// Takes the next thing that is due, and notes that it's being tried.
fn next(app: &App) -> Result<Step> {
    let now = now_ms();
    let is_due = |o: &Outcome| o.state == Progress::Trying || (o.state == Progress::Waiting && o.at <= now);
    if !app.db.read(|r| Ok(r.list::<Post>(POSTS)?.iter().any(|p| p.outcomes.iter().any(is_due))))? {
        return Ok(Step::Rest);
    }
    app.db.write(|w| {
        for mut post in w.list::<Post>(POSTS)? {
            let title = post.title();
            let Some(outcome) = post.outcomes.iter_mut().find(|o| is_due(o)) else { continue };
            let name = outcome.name.clone();
            let settled = |event, news| Ok(Step::Settled { post: post.id, event, news });
            let account = w.get::<Account>(ACCOUNTS, outcome.account)?;
            let step = match account {
                // Only one post is published at a time, so this one was left behind when the program stopped.
                _ if outcome.state == Progress::Trying => {
                    (outcome.state, outcome.problem) = (Progress::Unclear, "The program was stopped while posting".into());
                    settled("post_unclear", format!("Please check whether this is on {name}: {title}"))
                }
                None => {
                    (outcome.state, outcome.problem) = (Progress::Failed, "This account was removed".into());
                    settled("post_failed", format!("Not posted on {name}: {title}"))
                }
                Some(_) if now - outcome.at > TOO_LATE => {
                    (outcome.state, outcome.problem) = (Progress::Failed, "The program wasn't running at the planned time".into());
                    settled("post_failed", format!("Not posted on {name}, because its time was over: {title}"))
                }
                Some(account) if account.network == Network::Hand => {
                    outcome.state = Progress::Due;
                    settled("post_due", format!("Time to post on {name}: {title}"))
                }
                Some(account) => {
                    (outcome.state, outcome.tries) = (Progress::Trying, outcome.tries + 1);
                    let secret = w.0.open_table(SECRETS)?.get(account.id)?.map_or_else(String::new, |s| s.value().to_owned());
                    let picture = w.0.open_table(PICTURES)?.get((post.id, FULL))?.map(|b| b.value().to_vec());
                    Ok(Step::Publish(Box::new(Work { post: post.clone(), account, secret, picture })))
                }
            };
            w.put(POSTS, post.id, &post)?;
            return step;
        }
        Ok(Step::Rest)
    })
}

/// Publishes one post on one account. Returns whether there was something to do.
pub async fn publish_next(app: &App) -> Result<bool> {
    let work = match next(app)? {
        Step::Rest => return Ok(false),
        Step::Settled { post, event, news } => {
            tell(app, event, &news, post);
            return Ok(true);
        }
        Step::Publish(work) => work,
    };
    let Work { post, account, secret, picture } = &*work;
    let size = post.picture.map(|p| (p.width, p.height)).unwrap_or_default();
    let job = Job {
        account, secret, text: post.draft.text_for(account.id), picture: picture.as_deref(), size, alt: &post.draft.alt,
        // The same for every try, so Mastodon notices a double.
        key: format!("{}-{}-{}", post.created, post.id, account.id), now: now_ms(), site: &app.config.server.site,
    };
    let result = networks::publish(&app.apps.posts.http, &job).await;
    let news = app.db.write(|w| {
        // Read again: another account may have been settled meanwhile.
        let mut post: Post = require(w.get(POSTS, post.id)?, "Post")?;
        let title = post.title();
        let outcome = require(post.outcomes.iter_mut().find(|o| o.account == account.id), "Account")?;
        let mut news = None;
        match result {
            Ok(link) => (outcome.state, outcome.at, outcome.link, outcome.problem) = (Progress::Sent, now_ms(), link, String::new()),
            Err(Problem::Again(why, wait)) if usize::from(outcome.tries) <= WAITS.len() => {
                let wait = (WAITS[usize::from(outcome.tries) - 1] * 60).max(wait.min(3600));
                (outcome.state, outcome.at, outcome.problem) = (Progress::Waiting, now_ms() + wait * 1000, why);
            }
            Err(Problem::Again(why, _) | Problem::Refused(why)) => {
                news = Some(("post_failed", format!("Not posted on {}: {title}. {why}", account.name)));
                (outcome.state, outcome.problem) = (Progress::Failed, why);
            }
            Err(Problem::Unclear(why)) => {
                news = Some(("post_unclear", format!("Please check whether this is on {}: {title}. {why}", account.name)));
                (outcome.state, outcome.problem) = (Progress::Unclear, why);
            }
        }
        w.put(POSTS, post.id, &post)?;
        Ok(news)
    })?;
    if let Some((event, news)) = news { tell(app, event, &news, post.id); }
    Ok(true)
}

pub async fn publish_posts(app: App) {
    loop {
        let worked = publish_next(&app).await.unwrap_or_else(|e| {
            eprintln!("publishing a post failed: {}", e.message);
            false
        });
        if !worked {
            let _ = tokio::time::timeout(Duration::from_secs(5), app.apps.posts.wake.notified()).await;
        }
    }
}
