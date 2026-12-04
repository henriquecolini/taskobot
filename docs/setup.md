# Setup

About 20 minutes, once.

## 1. Telegram bot

1. In Telegram, open [@BotFather](https://t.me/BotFather) and send `/newbot`.
2. Keep the token it gives you: `TELEGRAM_BOT_TOKEN`.

Only listed users get answers, and you need your numeric ID for that. If you don't know it, deploy with
`ALLOWED_TELEGRAM_IDS` empty, send your bot a message, and look in the log for
`ignored a message from a user who is not allowed telegram_id=…`.

## 2. Google

In the [Google Cloud console](https://console.cloud.google.com):

1. Create a project.
2. **APIs & Services → Library**: enable **Google Calendar API** and **Google Tasks API**.
3. **Google Auth Platform → Branding**, with your own address in place of `bot.example.com`:
   - App name (`taskobot` is fine) and your email as the support and developer contact.
   - Home page: `https://bot.example.com/`
   - Privacy policy: `https://bot.example.com/privacy`
   - Authorized domains: `example.com` (the domain itself, without the subdomain).
   - Leave the logo empty. Adding one makes Google ask for verification.

   The bot serves both pages once it is deployed.
4. **Audience**: choose *External*.
5. **Clients → Create client → Web application**. Add this authorized redirect URI, with your own address:
   `https://bot.example.com/oauth/google/callback`
6. Keep the client ID and secret: `GOOGLE_CLIENT_ID`, `GOOGLE_CLIENT_SECRET`.
7. **Audience → Publish app**, so the status reads **In production**. In *Testing*, Google expires the sign-in
   every 7 days. If Google objects to the pages, deploy first (section 4 below) and publish afterwards. You don't
   need to submit the app for verification.

The app stays unverified, which is fine for personal use: when you sign in, Google shows a warning. Choose
*Advanced → Go to (your app)*.

Google needs a domain name for the redirect address; a bare IP address is not accepted.

## 3. Configuration

| Variable | |
|---|---|
| `TELEGRAM_BOT_TOKEN` | From BotFather |
| `ALLOWED_TELEGRAM_IDS` | Comma-separated IDs allowed to use the bot |
| `OWNER_TELEGRAM_ID` | Your ID. Only this one may use a Claude subscription |
| `APP_SECRET` | `openssl rand -hex 32`. Keep a copy; changing it disconnects every account |
| `PUBLIC_URL` | `https://bot.example.com`, matching the redirect URI |
| `GOOGLE_CLIENT_ID`, `GOOGLE_CLIENT_SECRET` | From step 2 |
| `PUSHOVER_TOKEN` | Optional. Enables loud phone alarms (section 6) |
| `DEFAULT_TIMEZONE` | Optional. Used until Google tells the bot yours |
| `WHISPER_MODEL` | Optional, default `small`. `base` is faster, `medium` more accurate and heavier |
| `WHISPER_NATIVE` | Optional, default `ON`. Set `OFF` if you build the image on a different CPU than it runs on |

## 4. Deploy with Coolify

1. Point a DNS record for your domain at the server.
2. In Coolify: **New resource → Public repository**, paste this repository's URL, and pick the
   **Docker Compose** build pack.
3. In **Environment Variables**, add the values above.
4. In the domain field of the `bot` service, enter `https://bot.example.com:8080` (the port tells Coolify where
   to forward; the public address stays on 443).
5. Deploy. The first build compiles the bot and whisper.cpp and takes a while.
6. `https://bot.example.com/health` should answer.

Without Coolify, put the variables in `.env`, run `docker compose up -d --build`, and put an https reverse proxy
in front of port 8080 (add a `ports:` entry to the compose file).

## 5. First conversation

Send `/start` to your bot. It asks for your language, sends a Google sign-in link, lets you tick which calendars
it should use, offers to create Personal, Work, Health and Home, and asks for Claude:

- **Owner, subscription:** run `claude setup-token` on your computer and paste the token in the chat. The bot
  deletes your message and stores the token encrypted.
- **Others:** paste an Anthropic API key from the [Claude console](https://console.anthropic.com).

The first voice note downloads the speech model (about 470 MB for `small`).

## 6. Phone alarms (optional)

Alarms ring your phone until you acknowledge them. They go through [Pushover](https://pushover.net), a paid app
(a one-time purchase per platform after a free trial).

1. Create a Pushover account and install the app on your phone.
2. At [pushover.net/apps/build](https://pushover.net/apps/build), create an application (call it `taskobot`).
3. Set its **API Token** as `PUSHOVER_TOKEN` on the server and redeploy.
4. Send `/alarm` to the bot, then send your **User Key** (not the API token). The bot deletes the message and
   rings a test.
5. Make sure the test is loud with the phone on silent. On Android, let Pushover's emergency notifications
   override Do Not Disturb; on iPhone, enable **Critical Alerts** for emergency priority in Pushover's settings.

Then just ask: "wake me at 6:40", or "ring me two hours before the flight". An unanswered alarm repeats every 30
seconds for 25 minutes. Answering the bot's message in Telegram stops it too. An alarm needs the server, the
internet and your phone's connection to all be working, so keep an ordinary alarm for anything you cannot miss.

## Keeping it

- Everything is in the `data` volume. A database backup is written nightly to `backups/` (the last seven are
  kept). Those are on the same disk, so copy them elsewhere, along with `files/` under each user and your
  `APP_SECRET`.
- Update by redeploying.
- To add someone, add their ID to `ALLOWED_TELEGRAM_IDS` and redeploy. They connect their own Google account and
  API key.
