# Git providers

RelicDig can fetch the frontend, backend and test code from Git repositories on **GitHub** (including GitHub Enterprise Server), **GitLab** (gitlab.com and self-managed), **Bitbucket Cloud** and **Azure DevOps Services**. A source names a provider, a repository and a ref, and RelicDig checks out that exact commit before it scans or runs anything:

```yaml
sources:
  web: { git: { provider: github, repo: acme/web, ref: main } }
  api: { git: { provider: gitlab, host: gitlab.acme.io, repo: platform/api, ref: release/2.4 } }
  qa:  { git: { provider: azure, repo: acme/Shop/e2e } }
```

Tokens never appear in the config, the logs, a process's arguments or `.git/config`.

- [Quick start](#quick-start)
- [Where credentials come from](#where-credentials-come-from)
- [How repositories are fetched](#how-repositories-are-fetched)
- [GitHub](#github)
- [GitLab](#gitlab)
- [Bitbucket Cloud](#bitbucket-cloud)
- [Azure DevOps](#azure-devops)
- [The OAuth apps TestRelic registers](#the-oauth-apps-testrelic-registers)
- [Testing against a local server or GitHub Enterprise Server](#testing-against-a-local-server-or-github-enterprise-server)
- [Live tests](#live-tests)

## Quick start

```sh
echo "$GITHUB_PAT" | relicdig auth login github --with-token   # a token with the scopes below
relicdig repos list github          # what this login can read
relicdig init --from-git            # pick a repository for each role
relicdig sources sync               # fetch every Git source and print the commits
relicdig run                        # asks once before running code from the repositories
```

In CI, skip the login: set `RELICDIG_<PROVIDER>_TOKEN`, or let RelicDig use the CI system's own token (see below):

```sh
export RELICDIG_GITLAB_TOKEN=glpat-…      # CI: no login at all
```

**Interactive login without `--client-id` is not available yet.** Without `--with-token`, `relicdig auth login github`, `gitlab` or `azure` uses an OAuth device flow (open a link, enter a code) with TestRelic's OAuth apps. Those apps are not registered yet, so no release has their client IDs, and the command stops with exit code 2 and tells you to use `--with-token`, `RELICDIG_<PROVIDER>_TOKEN`, or `--client-id` with an OAuth app you registered yourself. See [The OAuth apps TestRelic registers](#the-oauth-apps-testrelic-registers).

`relicdig run --ref web=feature/x` checks out another ref of one source for a single run.

## Where credentials come from

For each provider and host, the first match wins:

1. **`RELICDIG_<PROVIDER>_TOKEN`**: `RELICDIG_GITHUB_TOKEN`, `RELICDIG_GITLAB_TOKEN`, `RELICDIG_BITBUCKET_TOKEN` (with `RELICDIG_BITBUCKET_EMAIL` for an API token), `RELICDIG_AZURE_TOKEN`. It applies to every host of that provider.
2. **The CI's own token**: `GITHUB_TOKEN` (for `github.com`, or the host of `GITHUB_SERVER_URL`), `CI_JOB_TOKEN` (for the host of `CI_SERVER_URL`; it clones but cannot call the API), `SYSTEM_ACCESSTOKEN` (Azure Pipelines).
3. **The OS keychain**, written by `relicdig auth login`: macOS Keychain, Windows Credential Manager, or the Secret Service on Linux (GNOME Keyring, KWallet). The entry's service is `relicdig` and its account `<provider>:<host>:<login>`; it holds the access token, the refresh token and the expiry as JSON.
4. **`credentials.toml`**, only if you logged in with `--insecure-storage` (for machines with no keychain, such as containers). See below.

An expired OAuth token is refreshed before it is used, and the new one is stored where the old one was. When a provider rejects a token (HTTP 401), the error says which `relicdig auth login …` command fixes it. A repository or ref that does not exist, or that the token cannot see (HTTP 404), is reported as "not found, or this credential has no access to it" and exits with code 2.

**Commands**

| Command | What it does |
| --- | --- |
| `auth login PROVIDER [--host H] [--with-token] [--client-id ID] [--insecure-storage]` | Logs in (device flow, or a token read from stdin), checks the token by asking who it belongs to, and stores it |
| `auth status` | Shows provider, host, login, scopes, expiry and where each credential is kept, and which variables override a stored login. Never prints a token |
| `auth logout PROVIDER [--host H]` | Removes the stored logins for that host (keychain and file) |
| `repos list PROVIDER [--org O] [--host H]` | Lists the repositories the credential can read; `--org` is a GitHub organisation, GitLab group, Bitbucket workspace or Azure DevOps organization |
| `sources sync` | Fetches every Git source at its ref and prints the commits and worktrees |
| `cache clean --repos` | Removes the cached clones (they are fetched again on next use) |

**Where the files are.** The config folder holds `accounts.json` (which logins are stored where; no secrets) and, with `--insecure-storage`, `credentials.toml`. The cache folder holds the bare mirrors and the approvals of remote commands.

| | Config folder | Cache folder |
| --- | --- | --- |
| Override | `RELICDIG_CONFIG_DIR` | `RELICDIG_CACHE_DIR` |
| Linux, macOS | `$XDG_CONFIG_HOME/relicdig`, else `~/.config/relicdig` | `$XDG_CACHE_HOME/relicdig`, else `~/.cache/relicdig` |
| Windows | `%APPDATA%\relicdig` | `%LOCALAPPDATA%\relicdig\cache` |

On Linux and macOS, `credentials.toml` is written with mode 0600 in a 0700 folder. On Windows, the file sits in your profile, whose default permissions already keep other users out (the Rust standard library cannot set Windows ACLs). `RELICDIG_NO_KEYRING=1` switches the keychain off (useful in containers and tests); `auth login` then needs `--insecure-storage`.

## How repositories are fetched

RelicDig runs the system `git` (2.31 or later) and keeps:

- one **partial bare mirror** per repository, fetched with `--filter=blob:none` (commits and trees, file contents on demand): `<cache>/repos/<provider>/<host>/<owner>/<repo>.git`;
- one **worktree** per source and commit, under the run folder: `.relicdig/work/<source>@<sha12>`. A worktree is reused while the commit stays the same, so reports can always read the code they describe. `results.json` records each source's provider, host, repository, ref and commit.

With a credential, the ref is resolved through the provider's API; without one (a public repository), from the mirror. `path:` in a source checks out only that subfolder plus the roots the roles name (a cone-mode sparse checkout), for large monorepos. Submodules are fetched only with `submodules: true`.

`RELICDIG_GIT` points RelicDig at another `git` executable. Every `git` call gets its credential as `GIT_CONFIG_COUNT` / `GIT_CONFIG_KEY_n=http.<origin>/.extraHeader` / `GIT_CONFIG_VALUE_n=Authorization: …` environment variables, so it is never in argv, a URL or a config file. Every call also sets `GIT_TERMINAL_PROMPT=0`, clears the credential helpers (no credential manager pop-ups) and points `core.hooksPath` at an empty folder, so no hook from a repository ever runs.

**Running code from a repository.** The tests' `install` and test command, a backend's `start` or `entry`, and a dev server's `proxy.start` run code from the configured repositories. The first interactive `relicdig run` (or `relicdig serve`, or `relicdig doctor --start`) that would execute them lists them and asks once (`serve` and `doctor --start` list only the stack's commands, since they never install or run the suite); the answer is remembered per repository and set of commands (in `approvals.json` in the cache folder), and asked again when the commands change; a later run that executes only some of the approved commands (`serve` or `doctor --start` after `run`) asks nothing. A run that is not interactive (CI) needs `--yes`, or it stops with exit code 2 before anything runs (`doctor --start` reports the stack check as failed instead).

## GitHub

| | |
| --- | --- |
| **Interactive login** | Not available yet: it is an OAuth device flow with TestRelic's GitHub App, which is not registered yet (see [below](#the-oauth-apps-testrelic-registers)). Until then, use a token, or `--client-id` with a GitHub App of your own. Once it exists, the app must be installed on the organisations or repositories you want to read; its user tokens expire after 8 hours and are refreshed automatically |
| **Token login** | `echo "$TOKEN" \| relicdig auth login github --with-token` with a fine-grained personal access token: **Contents: read**, **Metadata: read**, and **Pull requests: read and write** for `publish` comments. A classic token needs `repo` |
| **CI** | `GITHUB_TOKEN` in GitHub Actions reads the workflow's own repository; give the job `permissions: { contents: read, pull-requests: write }`. For other private repositories set `RELICDIG_GITHUB_TOKEN` to a fine-grained token |
| **Self-hosted** | GitHub Enterprise Server: `host: github.acme.io`. The API is `https://HOST/api/v3`. Logging in needs a GitHub App registered on that server: `relicdig auth login github --host github.acme.io --client-id <its client ID>` |
| **Git over HTTPS** | `Authorization: Basic base64(x-access-token:<token>)` |
| **Ref resolution** | `GET /repos/{owner}/{repo}/commits/{ref}` with `Accept: application/vnd.github.sha` (branch, tag or SHA) |
| **Comment API** | `POST /repos/{owner}/{repo}/issues/{n}/comments`, then `PATCH /repos/{owner}/{repo}/issues/comments/{id}` on later runs |

## GitLab

| | |
| --- | --- |
| **Interactive login** | OAuth device authorization grant (GitLab 17.3 and later; generally available in 17.9). On an older instance, or one with the device grant switched off, RelicDig falls back to authorization code with PKCE: it prints a link to open in a browser on the same machine and listens on `http://127.0.0.1:38765/callback`. Tokens expire after 2 hours and are refreshed automatically. On gitlab.com this needs TestRelic's application, which is not registered yet (see [below](#the-oauth-apps-testrelic-registers)): until then, use a token, or `--client-id` with an application of your own |
| **Scopes** | `api` (merge request notes, repository lists) and `read_repository` (clone) |
| **Token login** | `echo "$TOKEN" \| relicdig auth login gitlab --with-token` with a personal, project or group access token with `api` and `read_repository` (`read_api` instead of `api` is enough until you post comments) |
| **CI** | `CI_JOB_TOKEN` clones the projects that allow this project's job token (the target project's **CI/CD job token allowlist**), but cannot call the API: RelicDig then resolves refs from the mirror. To resolve through the API or post notes, set `RELICDIG_GITLAB_TOKEN` to a project or group access token |
| **Self-hosted** | `host: gitlab.acme.io`. The API is `https://HOST/api/v4`. Logging in needs an application registered on that instance: `relicdig auth login gitlab --host gitlab.acme.io --client-id <its application ID>` |
| **Git over HTTPS** | `Authorization: Basic base64(oauth2:<token>)`; with `CI_JOB_TOKEN`, `gitlab-ci-token:<token>` |
| **Ref resolution** | `GET /projects/:id/repository/commits/:ref` (the project ID is the URL-encoded path) |
| **Comment API** | `POST /projects/:id/merge_requests/:iid/notes`, then `PUT /projects/:id/merge_requests/:iid/notes/:note_id` |

## Bitbucket Cloud

| | |
| --- | --- |
| **Interactive login** | None: Bitbucket has no device flow, and v1 needs no OAuth app. Create an **API token** (Atlassian account settings → Security → API tokens; app passwords were retired) and pipe your Atlassian account email and the token, on two lines: `printf '%s\n%s\n' "$EMAIL" "$TOKEN" \| relicdig auth login bitbucket --with-token` |
| **Scopes** | `read:user:bitbucket`, `read:workspace:bitbucket`, `read:repository:bitbucket`, and `read:pullrequest:bitbucket` (which covers commenting) |
| **Access tokens** | A repository, project or workspace access token works too: pipe it alone on one line. It is sent as `Bearer` |
| **CI** | `RELICDIG_BITBUCKET_TOKEN`, plus `RELICDIG_BITBUCKET_EMAIL` for an API token |
| **Self-hosted** | Not supported yet: a `host` other than `bitbucket.org` is refused. Bitbucket Data Center is planned for v1.x |
| **REST auth** | An API token with its email: `Basic base64(email:token)`; an API token alone, or an access token: `Bearer <token>` |
| **Git over HTTPS** | API token: `Basic base64(x-bitbucket-api-token-auth:<token>)`; access token: `Basic base64(x-token-auth:<token>)`. Atlassian's [Using API tokens](https://support.atlassian.com/bitbucket-cloud/docs/using-api-tokens/) page documents both static user names (checked 2026-12-14) |
| **Repository lists** | `GET /2.0/user/workspaces`, then `GET /2.0/repositories/{workspace}?role=member` for each (the cross-workspace `GET /2.0/repositories` was retired in 2026) |
| **Ref resolution** | `GET /2.0/repositories/{workspace}/{repo}/refs/branches/{name}`, then `…/refs/tags/{name}`; a SHA through `…/commit/{sha}` |
| **Comment API** | `POST /2.0/repositories/{workspace}/{repo}/pullrequests/{id}/comments`, then `PUT …/comments/{comment_id}` |

## Azure DevOps

| | |
| --- | --- |
| **Interactive login** | Microsoft Entra ID device code flow (`https://login.microsoftonline.com/organizations`) with TestRelic's multi-tenant Entra app, for work and school accounts. Azure DevOps OAuth is not used: it takes no new apps and is being retired. Tokens expire after about an hour and are refreshed automatically. The Entra app is not registered yet (see [below](#the-oauth-apps-testrelic-registers)): until then, use a personal access token, or `--client-id` with an Entra app of your own |
| **Personal Microsoft accounts** | Entra does not serve personal accounts for Azure DevOps: use a personal access token |
| **Token login** | `echo "$PAT" \| relicdig auth login azure --with-token` with a PAT with **Code: read** (or **Code: read & write** to post pull request comments) and **User Profile: read**, created for **All accessible organizations** (the login check reads your profile). A PAT for one organization works as `RELICDIG_AZURE_TOKEN` |
| **CI** | `SYSTEM_ACCESSTOKEN` in Azure Pipelines (map it with `env: { SYSTEM_ACCESSTOKEN: $(System.AccessToken) }`). The build service account needs **Read** on the other repositories, and **Contribute to pull requests** for comments |
| **Repositories** | `repo: org/project/repo` |
| **Self-hosted** | Not supported yet: a `host` other than `dev.azure.com` is refused. Azure DevOps Server is planned for v1.x |
| **Auth (REST and Git)** | Entra and pipeline tokens: `Authorization: Bearer <token>`. PATs: `Basic base64(:<PAT>)` (an empty user name). A token in `RELICDIG_AZURE_TOKEN` that is a JWT is sent as `Bearer`, anything else as a PAT |
| **Ref resolution** | `GET …/_apis/git/repositories/{repo}/refs?filter=heads/{name}` (then `tags/`, peeled), or `…/commits/{sha}` |
| **Comment API** | `POST …/pullRequests/{id}/threads` (a closed thread, so it never blocks completion), then `PATCH …/threads/{threadId}/comments/{commentId}` to update the thread's first comment |

## The OAuth apps TestRelic registers

Interactive login needs a public OAuth client (no secret) per provider. A build gets their client IDs from the build variables below, at compile time, and `--client-id` overrides them. **They are not registered yet, and no release has them compiled in.** Until they are, `relicdig auth login github`, `gitlab` or `azure` without `--with-token` and `--client-id` stops with exit code 2 and says what to do instead: pipe a token into `--with-token`, set `RELICDIG_<PROVIDER>_TOKEN`, or pass `--client-id` with an OAuth app you registered yourself. Bitbucket needs no app.

| Provider | Register | Settings | Build variable |
| --- | --- | --- | --- |
| GitHub | A **GitHub App** owned by the TestRelic organisation | **Enable Device Flow**; repository permissions **Contents: read**, **Metadata: read**, **Pull requests: read and write**; **Expire user authorization tokens** on (refresh tokens); no webhook; installable by any account. Users install it on the repositories RelicDig should read | `RELICDIG_GITHUB_CLIENT_ID` |
| GitLab | An **application** on gitlab.com | **Confidential: off** (a public client); scopes `api` and `read_repository`; redirect URI `http://127.0.0.1:38765/callback` (used only by the PKCE fallback) | `RELICDIG_GITLAB_CLIENT_ID` |
| Azure DevOps | A **multi-tenant Microsoft Entra app** ("Accounts in any organizational directory") | **Allow public client flows: yes** (device code); API permission **Azure DevOps → user_impersonation** (delegated); no secret | `RELICDIG_AZURE_CLIENT_ID` |

To compile them in, set the three variables (client IDs are not secrets) in the environment of `cargo build`. For releases, add a step to `.github/build-setup.yml` that copies them from repository variables into `$GITHUB_ENV` (it has no such step yet), and regenerate `release.yml` with `dist generate`. Self-hosted GitHub Enterprise Server and GitLab need an app of their own on that server; pass its ID with `--client-id`.

## Testing against a local server or GitHub Enterprise Server

`RELICDIG_<PROVIDER>_WEB_URL` (Git and OAuth pages) and `RELICDIG_<PROVIDER>_API_URL` replace a provider's endpoints; for Azure DevOps also `RELICDIG_AZURE_LOGIN_URL` (the Entra authority) and `RELICDIG_AZURE_PROFILE_URL`. Credentials are still looked up for the configured `host`. They exist for tests (the token-leak test serves a repository from a local `git http-backend`) and for an unusual GitHub Enterprise Server layout; a normal GHES or self-managed GitLab only needs `host:`.

## Live tests

`crates/rd-git/tests/live.rs` runs one smoke test per provider (who am I, resolve a ref of a private repository, create and then update a pull request comment) when `RELICDIG_LIVE_TESTS=1`. The nightly workflow `.github/workflows/live.yml` runs them, and a second job runs shop-node end to end from three private repositories (frontend on GitHub, backend on GitLab, tests on Azure DevOps). Every part skips itself with a notice while its settings are missing, and none are set up yet: so far only the pull request comment runs live, on GitHub (this repository's own CI publishes its shop-node run on pull requests from its own branches). Git sources on all four providers, and comments on GitLab, Bitbucket and Azure DevOps, are tested against mock servers (`crates/rd-git/tests/providers.rs`) and a local Git server. To switch the live tests on, a maintainer creates:

| Kind | Name | Value |
| --- | --- | --- |
| Secret | `RELICDIG_LIVE_GITHUB_TOKEN`, `RELICDIG_LIVE_GITLAB_TOKEN`, `RELICDIG_LIVE_AZURE_TOKEN`, `RELICDIG_LIVE_BITBUCKET_TOKEN` | Tokens with the scopes above, for test accounts only |
| Secret | `RELICDIG_LIVE_BITBUCKET_EMAIL` | The Bitbucket test account's email |
| Variable | `RELICDIG_LIVE_<P>_REPO`, `RELICDIG_LIVE_<P>_REF`, `RELICDIG_LIVE_<P>_PR` (`<P>`: `GITHUB`, `GITLAB`, `BITBUCKET`, `AZURE`) | A private repository, a ref in it (default `main`) and an open pull request whose comments the test may write; `RELICDIG_LIVE_GITLAB_HOST` for a self-managed instance |
| Variable | `RELICDIG_LIVE_E2E_GITHUB_REPO`, `RELICDIG_LIVE_E2E_GITLAB_REPO`, `RELICDIG_LIVE_E2E_AZURE_REPO` | Private repositories holding `examples/shop-node/frontend`, `backend` and `tests`, each folder's contents at the repository root, on `main` |

The smoke test's comment carries its own marker (`<!-- relicdig:live-smoke -->`), so it never touches a real summary comment.
