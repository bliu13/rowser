# Explanation: deployment environments

rowser adapts to the environment it was packaged into. These are enforced
by the *distribution or runtime*, not by us — we detect and report them
(Chromium and Firefox do the same) and never claim to provide them.

## What exists, and what it is

| Environment     | What it actually is                                    | Our stance                                                                   |
|:----------------|:-------------------------------------------------------|:-----------------------------------------------------------------------------|
| SELinux         | Linux MAC (Fedora, RHEL)                               | Detect via `/sys/fs/selinux/enforce`                                         |
| AppArmor        | Linux MAC (Debian, Ubuntu, SUSE)                       | Detect via securityfs markers                                                |
| Flatpak         | Desktop-app sandbox (portal-based)                     | Detect via `/.flatpak-info`, `/app/bin`                                      |
| Snap            | Ubuntu package runtime (strict or classic confinement) | Detect via `/run/snapd`, `/snap`                                             |
| AppImage        | **Portable archive format — not confinement**          | Detect via `APPIMAGE`; report so diagnostics do not mistake it for a sandbox |
| Docker / Podman | OCI containers; Podman is rootless by default          | Detect via `/.dockerenv`, `/run/.containerenv`, cgroup markers               |

Detection lives in `browser-platform` (`DeploymentEnvironment`), exposed
through `browser-sandbox::deployment_environment()`. It is read-only,
best-effort, and fails toward "nothing detected" rather than guessing.

## Why detect rather than enforce

- The MAC/packaging layer is owned by the distro or runtime; our job is to
  behave correctly inside it (e.g. not assume paths a Flatpak sandbox hides).
- Reporting it keeps the truth available: "running inside Flatpak under
  AppArmor" is different from "bare metal, uncontained". Nothing renders
  the environment; the exposure above is the seam any consumer
  (diagnostics, a settings row) would read.
- Container detection also informs the disposable-session story: a container
  is already an isolation boundary, so the process split adds defense in
  depth rather than being the only layer.
