# CI and pull requests

In CI, `relicdig run` gates the build through its [exit codes](commands.md#exit-codes) and thresholds, `relicdig publish` keeps one up-to-date summary comment on the pull or merge request, and `relicdig impact` picks the tests a change needs.

## Gate the build

```sh
relicdig run --yes --fail-on tests,threshold --min-frontend-blocks 60 --min-backend-blocks 70
```

`--fail-on tests` (the default) exits 1 when a test fails; adding `threshold` exits 4 when the share of a tier's blocks that tests reached is below its minimum, in percent (`thresholds:` in the config, or the flags). With both, failed tests take precedence: the exit code is 1. `--yes` runs the commands from Git sources (install, start, the test command) without asking. Keep `.relicdig/latest/` as an artifact: `report/` is the HTML report, `results.json` the data, `lcov.info` and `cobertura.xml` the coverage files your CI's coverage widget reads. On Linux and macOS `latest` is a link to the run's folder; on Windows it is a text file that names the folder (`runs/<run ID>`).

## Comment on the pull request

`relicdig publish` posts the run's summary on the pull or merge request the CI job runs for, and on later runs edits that same comment (it carries a hidden `<!-- relicdig:summary -->` marker) instead of adding another. The comment has:

1. one line with the result, for example `5 tests · 4 passed · 1 failed · frontend 9/10 blocks · backend 11/19 blocks`;
2. **Changed code covered by E2E**: of the code lines the pull request adds or changes under the frontend and backend roots, how many a test ran, and up to 10 changed blocks no test reaches, linked to their lines;
3. **Tests that exercise this change**: up to 15 titles;
4. the failed tests, each with the tier the failure points to and its first error line;
5. a link to the report when `RELICDIG_REPORT_URL` is set.

The comment never contains source code: only test titles, file paths, line numbers and the first line of each failed test's error.

The comment is checked live on GitHub, on this repository's own pull requests; on GitLab, Bitbucket and Azure DevOps it has so far run only against mock servers of their APIs (see [Live tests](providers.md#live-tests)).

`publish` summarises the latest run (`--run` takes a run ID or a `results.json` file) and finds the pull request, the repository and the target branch in the CI system's variables:

| CI | Pull request | Repository and host | Target branch | Token |
| --- | --- | --- | --- | --- |
| GitHub Actions | the event's `pull_request.number` | `GITHUB_REPOSITORY`, `GITHUB_SERVER_URL` | `GITHUB_BASE_REF` | `GITHUB_TOKEN` with `pull-requests: write` |
| GitLab CI | `CI_MERGE_REQUEST_IID` | `CI_PROJECT_PATH`, `CI_SERVER_URL` | `CI_MERGE_REQUEST_TARGET_BRANCH_NAME` | `RELICDIG_GITLAB_TOKEN` (a project or group access token with `api`; `CI_JOB_TOKEN` cannot post notes) |
| Bitbucket Pipelines | `BITBUCKET_PR_ID` | `BITBUCKET_WORKSPACE`, `BITBUCKET_REPO_SLUG` | `BITBUCKET_PR_DESTINATION_BRANCH` | `RELICDIG_BITBUCKET_TOKEN` (and `RELICDIG_BITBUCKET_EMAIL` for an API token) |
| Azure Pipelines | `SYSTEM_PULLREQUEST_PULLREQUESTID` | `SYSTEM_COLLECTIONURI`, `SYSTEM_TEAMPROJECT`, `BUILD_REPOSITORY_NAME` | `SYSTEM_PULLREQUEST_TARGETBRANCH` | `SYSTEM_ACCESSTOKEN` |

Outside CI, `relicdig publish --pr 42 --base origin/main` posts on pull request 42 of the repository your `origin` remote points at, with a stored credential (`relicdig auth login`) or a `RELICDIG_<PROVIDER>_TOKEN`. Only the cloud hosts are recognised from a remote (github.com, gitlab.com, bitbucket.org, and Azure DevOps on dev.azure.com or `*.visualstudio.com`); GitHub Enterprise Server and self-managed GitLab work from their CI variables. `--dry-run` prints the comment instead of posting it, and needs no token.

The changed-code sections compare the checkout with its merge base with `origin/<target branch>` (`--base` names another ref), so the checkout needs the target branch: GitHub's `actions/checkout` with `fetch-depth: 0`, or `git fetch origin main` before `publish`. Without it, or outside CI without `--base`, the comment says why changed code is not listed and shows the rest. See [Git providers](providers.md) for tokens and self-hosted servers.

## Run only the tests a change needs

```sh
relicdig impact --base origin/main --run baseline/results.json
```

`impact` compares `--head` (default: the working tree, uncommitted and untracked files included) with its merge base with `--base`, in every source's repository, maps the changed lines to blocks with the scanner on the head version, and selects every test whose coverage in the baseline run includes a changed block. Block IDs are built from names, not line numbers, so a baseline from the main branch still names the same functions. The baseline is `--run`: a run ID, `latest`, or a `results.json` file, typically the artifact saved by the last run on the main branch.

It is safe by default:

- a changed line at module level (imports, top-level constants, route registration) selects every test that ran code in that file;
- a changed test file selects its own tests; another changed file in the test folder (a helper, fixture or config) selects every test;
- a deleted code file selects every test that ran code in it;
- a new code file, or any other changed file in a source (configuration, migrations, assets) selects every test, and says why;
- documentation and images (`*.md`, `*.png`, `LICENSE`, …) select nothing.

Without `--head`, untracked files count as changes too. Keep the downloaded baseline and the `.relicdig/` run folder in `.gitignore` (or outside the source folders), or `impact` selects every test because of them.

`--print grep` (the default) prints a Playwright `--grep` pattern, `.` when every test is selected and `$^` when none is; `--print files` prints `file:line` per test; `--print json` the whole answer, with the changed blocks, the reasons each test was picked, and the changed blocks no test covers. With a stored run, `impact` also writes `impact.json` into the run folder and adds the **Impact** view to its HTML report.

```sh
npx playwright test --pass-with-no-tests --grep "$(relicdig -q impact --base origin/main --run baseline/results.json)"
```

When no test is selected the pattern matches none, so Playwright needs `--pass-with-no-tests`; `-q` keeps progress lines (such as a Git source's sync line) out of the pattern.

## GitHub Actions

```yaml
name: e2e-coverage
on: [pull_request]
permissions: { contents: read, pull-requests: write }
jobs:
  relicdig:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
        with: { fetch-depth: 0 }          # publish compares with the target branch
      - uses: actions/setup-node@v4
        with: { node-version: 22 }
      - run: curl -fsSL https://is.gd/relicdig | sh
      - run: npm ci && npx playwright install --with-deps chromium
        working-directory: tests
      - run: relicdig run --yes --fail-on tests,threshold
      - if: always()
        uses: actions/upload-artifact@v4
        with: { name: relicdig-report, path: .relicdig/latest/ }
      - if: always()
        run: relicdig publish
        env: { GITHUB_TOKEN: "${{ secrets.GITHUB_TOKEN }}" }
```

Pull requests from forks get a read-only `GITHUB_TOKEN`, so `publish` cannot comment on them; run it in a `pull_request_target` or `workflow_run` job if you need that, and never check out and run the fork's code there. `publish` reads the pull request number from `pull_request` and `pull_request_target` events (and from comments on a pull request); a `workflow_run` event has none it reads, so pass `--pr` there. GitHub sets the target branch (`GITHUB_BASE_REF`) only for `pull_request` and `pull_request_target` events: for any other event, also pass `--base`, or the comment lists no changed code.

## GitLab CI

```yaml
relicdig:
  image: mcr.microsoft.com/playwright:v1.61.1-noble   # match your suite's Playwright version
  script:
    - curl -fsSL https://is.gd/relicdig | sh
    - export PATH="$HOME/.relicdig/bin:$PATH"
    - (cd tests && npm ci)
    - git fetch origin "$CI_MERGE_REQUEST_TARGET_BRANCH_NAME"
    - relicdig run --yes
  after_script:
    - export PATH="$HOME/.relicdig/bin:$PATH"
    - relicdig publish
  variables:
    RELICDIG_GITLAB_TOKEN: $RELICDIG_GITLAB_TOKEN   # a masked project access token with `api`
  artifacts:
    when: always
    paths: [.relicdig/latest/]
    reports:
      coverage_report: { coverage_format: cobertura, path: .relicdig/latest/cobertura.xml }
  rules: [{ if: $CI_PIPELINE_SOURCE == "merge_request_event" }]
```

## Bitbucket Pipelines

```yaml
pipelines:
  pull-requests:
    '**':
      - step:
          image: mcr.microsoft.com/playwright:v1.61.1-noble
          script:
            - curl -fsSL https://is.gd/relicdig | sh
            - export PATH="$HOME/.relicdig/bin:$PATH"
            - (cd tests && npm ci)
            - git fetch origin "$BITBUCKET_PR_DESTINATION_BRANCH"
            - relicdig run --yes
          after-script:
            - export PATH="$HOME/.relicdig/bin:$PATH"
            - relicdig publish        # RELICDIG_BITBUCKET_TOKEN as a secured repository variable
          artifacts: [.relicdig/latest/**]
```

## Azure Pipelines

```yaml
pr: [main]
pool: { vmImage: ubuntu-latest }
steps:
  - checkout: self
    fetchDepth: 0
  - script: curl -fsSL https://is.gd/relicdig | sh && echo "##vso[task.prependpath]$HOME/.relicdig/bin"
  - script: cd tests && npm ci && npx playwright install --with-deps chromium
  - script: relicdig run --yes
  - script: relicdig publish
    condition: always()
    env: { SYSTEM_ACCESSTOKEN: $(System.AccessToken) }   # the build service needs "Contribute to pull requests"
  - task: PublishCodeCoverageResults@2
    condition: always()
    inputs: { summaryFileLocation: .relicdig/latest/cobertura.xml }
```
