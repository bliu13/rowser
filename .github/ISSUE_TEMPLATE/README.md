# Issue and discussion templates

GitHub renders issue forms from YAML under `.github/ISSUE_TEMPLATE/`. It has
no template mechanism for Discussions — categories and their descriptions are
configured through the repository UI, not files. This directory therefore
holds only issue templates; the Discussions setup is applied once via the
GitHub UI and recorded in the root `README.md` so it is not lost.

## Issue templates

| File                  | Purpose                                                                                          |
| --------------------- | ------------------------------------------------------------------------------------------------ |
| `config.yml`          | Keeps blank issues enabled and routes security reports and questions to the right channel.       |
| `bug_report.yml`      | Reproducible bug reports: expected vs. actual behavior, steps, version, platform.                |
| `feature_request.yml` | Problem-first feature requests, with a scope check against the ADRs.                             |
| `portability.yml`     | Build/runtime failures on a specific OS/architecture, with the full target matrix as a dropdown. |

Templates reference only paths that exist in the repository and avoid
ephemeral content (counts, versions, dates).
