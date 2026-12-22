# Rust Social Planner

Plan social posts in a calendar and publish them on several networks at the right time. One small Rust program with a web dashboard, sign-in and alerts.

![A calendar with posts that are planned, posted and waiting for approval](/docs/posts.jpg)

## What it does

- Plans posts in a calendar and publishes them at the chosen minute, on several accounts at once.
- Posts by itself on Bluesky, Mastodon, Telegram and Discord.
- For Instagram, Facebook, LinkedIn, X, TikTok and others it reminds a person at the right time, with the text and picture ready.
- Checks the length for each network before you plan, and lets an account have its own text.
- Shrinks pictures to fit, and removes hidden details like the place where a photo was taken.
- Can hold posts until an admin says yes.
- Tries again when a network is busy, and tells you when something wasn't posted.
- Never posts twice: when it isn't sure whether a post is online, it asks you to look.
- Lets clients sign in as viewers to see the plan.

It is inspired by Postiz and written from scratch.

## Connect your accounts

An admin opens **Social posts**, then **Accounts**. Each password or token is tried before it's saved.

| Network | What you need |
|---|---|
| Bluesky | An app password, from Settings, Privacy and security. Don't use your normal password |
| Mastodon | An access token with `read:accounts`, `write:statuses` and `write:media`, from Preferences, Development |
| Telegram | A bot from @BotFather, made an admin of your channel |
| Discord | A webhook address, from the settings of the channel |
| Others | Nothing. Choose **By hand** and give it a name |

Under **Alerts** you can get the reminders and problems in Slack, Discord or another program. Set `site` in `client.toml`, so they contain a link.

## Let someone approve posts

Set `approval = true` under `[posts]` in `client.toml`. Posts by editors then wait until an admin says yes, also after each change.

## Know the limits

- Instagram, Facebook, LinkedIn, X and TikTok only let programs post after their own review or for a fee. Those posts are made by hand.
- The program must be running at the planned time. A post that is more than six hours late isn't published by itself.
- One picture for each post. No videos, no series of pictures.
- Bluesky shows no preview for a link, and mentions like @name aren't linked there.
- It doesn't show likes, comments or numbers.
- Times follow `utc_offset` in `client.toml`, which doesn't change to summer time by itself.
- Passwords and tokens are stored readable in the data file. Keep that file and its backups private.
- Deleting a post here doesn't delete it on the networks.
- Posting was tested with stand-ins for the networks, not with real accounts. Send one test post for each account before you rely on it.

## Run it on Windows

You need [Rust](https://rustup.rs) and nothing else. The first build downloads the right toolchain and takes a few minutes.

```powershell
cargo run --release
```

Open <http://127.0.0.1:8080> and create the admin account.

## Run it on Linux

The Linux build has not been tested yet. It needs a C compiler, `pkg-config` and the OpenSSL headers.

```sh
RUSTUP_TOOLCHAIN=stable cargo run --release
```

## Set it up for a client

1. Copy this repository.
2. Edit `client.toml`: name, colours, time zone, and which apps are on.
3. Replace `branding/logo.svg`.
4. Start it and create the admin account **before** the site is reachable from the internet. Until then, the first visitor could create it.
5. Put it behind a web server that provides HTTPS, pass on the original `Host` header, and set `secure_cookies = true`.

Back up the `data` folder while the program is stopped. It holds everything.

## Test it

```powershell
cargo test
```

The tests start the real server on a free port and use it like a browser would.

## More apps

This project is made from [rust-client-starter](https://github.com/txrunx/rust-client-starter), which has all apps together in one dashboard.
