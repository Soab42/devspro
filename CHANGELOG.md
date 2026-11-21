# Changelog

Release notes for DevsPro. `scripts/release.mjs` reads this file: the section
for the version being released becomes the in-app update notes and the
website's changelog. Keep the headings in this shape — `## <version> — <date>`
(or `## Unreleased`), then `### <group>` and `- ` bullets.

## 0.2.0 — 2026-11-21

### New
- **Unlock with Windows Hello.** A profile with a password can turn on Windows Hello in Settings → Password. The lock screen then offers it beside the password, which keeps working.
- **Device authentication on Linux.** The same for Linux: the desktop's own dialog asks for your login password, or your fingerprint where the system has it set up. Turn it on per profile in Settings → Password.
- **Reconnect dropped SSH and SFTP connections.** DevsPro notices when the server or network drops a connection, says so, and offers Reconnect, which opens the same folders again. Settings → Remote sessions can also disconnect sessions left unused for 15 minutes to 4 hours, with a minute's warning first (off by default).
- **Copy and move between server folders in SFTP.** Copy to… and Move to… on a remote file or a selection, with a folder picker and a choice of Replace, Keep both or Skip when a name is taken. The Local pane can select files too, and copy or move them to the server.
- **Terminal settings.** Choose the default shell (PowerShell 7, Windows PowerShell, cmd, Git Bash, WSL, Nushell, or your own), its arguments and the folder it starts in. The side terminal now has tabs.
- **AI agents keep running in the background,** like terminals and SFTP. The sidebar shows how many are running.
- **Tooltips on every button,** shown on hover or keyboard focus, with keyboard shortcuts where there are some.

### Improved
- **Installing AI agents** uses the vendor's own installer where there is one, so Claude Code and Qwen Code no longer need Node.js. When an agent does need npm and it is missing, DevsPro offers to install Node.js first and then carries on.
- **nginx installed with winget** now starts and reloads, and nginx has Start and Stop buttons on both Windows and Linux.
- **Tools installed while DevsPro is open** are found at once, without restarting it.
- **Apps page:** an Install button on each row, status labels no longer cut off, and a short header in your system's terms.
- **Background checks pause while the window is minimised,** so an SSH host isn't kept busy in the background.
- **The memory watchdog** is on by default on Linux and off on Windows. A setting you have saved is kept.
- **Settings:** the Interface size row lines up with the rest, and rows fit when the page is narrow.

### Fixed
- **Windows:** adding a site no longer fails with "Access is denied" when another program holds the hosts file open.
- **SFTP on Windows:** Up and the path bar in the Local pane work with Windows paths.

## 0.1.0 — 2026-11-10

### System
- **Dashboard**: live CPU, memory, GPU, storage and network, with a health summary.
- **Memory**: RAM per app with start and stop, a RAM watchdog, dropping caches and a full reset.
- **Processes**: what is listening on which port, and stop it.
- **Cleaner**: see how much space you can free, grouped by risk. Covers package caches (npm, pnpm, composer, cargo, gradle and more), Docker leftovers, large files and folders, idle projects' `node_modules`, `target` and `.next`, and the apt cache, journal and old snaps. Includes a Storage map and a history of past cleans. Scans change nothing, and every clean goes through a review list.

### Web and services
- **Web Server & SSL**: proxy or Laravel sites served by nginx or Apache, each with a locally trusted HTTPS certificate. XAMPP, WAMP and Laragon installs are found from their running process. Optional public Cloudflare tunnel per site. A New Project wizard scaffolds Laravel, adds the site, creates the database, writes `.env` and runs migrations.
- **Docker**: start, stop, restart, logs, and remap published ports.
- **Databases**: MySQL, PostgreSQL, MongoDB and Redis, each with an admin UI, plus users, backup and restore.
- **Data browser**: a browser for any MySQL or PostgreSQL server, with structure, a filterable grid with inline editing, clickable relations, a multi-sheet SQL console, and CSV, JSON and INSERT export. Read-only per connection until you switch it.
- **Redis**: browse keys by pattern and watch Laravel queues.
- **Mail Catcher**: Mailpit, built in or in Docker.
- **LLM Traces (beta)**: a local Langfuse and LangSmith. Point an app's Langfuse, LangSmith or OpenTelemetry SDK at DevsPro and read every trace as a waterfall of LLM calls, tools and steps. Nothing leaves the machine.
- **Workers**: any command kept running in the background, such as a Laravel queue worker.
- **Scheduled tasks**: recurring commands written to crontab (Task Scheduler on Windows), with each run's output.
- **Logs**: tail nginx and Laravel logs per site.
- **Hosts file**: edit `/etc/hosts` entry by entry.

### Terminal and remote
- **Terminal**: local and SSH shells with split panes, multiple windows, pop-out windows and a file browser that follows the shell. A docked terminal is available on every page (Ctrl+`). Terminals keep running when you leave the page. Paste screenshots with Ctrl+V; right-click pastes.
- **Command library**: 889 commands for Git, Docker, Kubernetes, Laravel, Nginx, systemd, MySQL, PostgreSQL and more, plus your own. Destructive commands ask before they run.
- **SSH**: saved hosts, key generation and install on a host, and remembered passwords, stored encrypted.
- **SFTP**: a two-pane file browser and transfers. It logs in with the same keys as the terminal's ssh.
- **AI agents**: launch Claude Code, Codex, Gemini CLI, OpenCode, Copilot CLI, Aider and others in a project folder, each in its own tab.

### Files and tools
- **Files**: a Finder-style explorer with USB drives, phones, cameras, Google Drive and network shares. Files open in editor tabs with syntax highlighting, Format document, git status, change bars, inline diff, blame and file history.
- **Env Diff**: compare two `.env` files and copy values across.
- **Apps**: install common dev tools such as nginx, Docker, PHP, Node/nvm and cloudflared.
- **Settings**: theme, interface zoom, autostart and tray, and backup and restore to one JSON file.
- **Profiles**: name and password are optional.
- **Forgot your password?** The lock screen can reset it: your computer asks for an administrator's approval, then you choose a new password or none. Nothing else is lost, since the password never encrypted anything. Settings → Password sets, changes or removes it.
- **In-app updates**: DevsPro checks for a new version, verifies its signature and installs it with one password or UAC prompt.
