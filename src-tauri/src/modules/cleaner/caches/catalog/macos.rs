//! Where the caches live on macOS: `~/Library/Caches` for most tools, each
//! tool's own dot-directory where it keeps one (npm, cargo, gradle, bun use
//! the same ones as on Linux), Xcode's build and simulator caches, and the
//! Trash at `~/.Trash`.
//!
//! Process names are the executables' as `ps` shows them (`Google Chrome`,
//! `firefox`); VS Code's executable is a generic `Electron` or `Code`, so it
//! is recognised by its app bundle instead.

use super::*;

const XCODE: &str = "Xcode";

pub(super) fn entries(host: &Host, add: &mut dyn FnMut(Entry)) {
    use Risk::{Danger, Review, Safe};
    let h = &host.home;
    let lib = h.join("Library");
    let caches = lib.join("Caches");
    // A few cross-platform tools follow XDG on every Unix, macOS included.
    let xdg = h.join(".cache");

    // JavaScript
    add(Entry::new("npm", JS, "npm cache", "Downloaded packages; npm fetches them again when needed.", Safe, vec![h.join(".npm/_cacache")])
        .tool(host.tool("npm", &["npm"], &["cache", "clean", "--force"]))
        .blocked_by(&[Blocker::Installing("npm")]));
    add(Entry::new("npm-npx", JS, "npx cache", "Packages run once with npx; fetched again on next use.", Safe, vec![h.join(".npm/_npx")])
        .blocked_by(&[Blocker::Installing("npm")]));
    if let Some(store) = host.pnpm_store.as_ref().filter(|s| s.starts_with(h) && *s != h) {
        add(Entry::new("pnpm-store", JS, "pnpm store", "Prune drops only packages no project links to.", Safe, vec![store.clone()])
            .tool(host.tool("pnpm", &["pnpm"], &["store", "prune"]))
            .blocked_by(&[Blocker::Installing("pnpm")]));
    }
    add(Entry::new("pnpm-cache", JS, "pnpm metadata cache", "Registry metadata; pnpm fetches it again.", Safe, vec![caches.join("pnpm")])
        .blocked_by(&[Blocker::Installing("pnpm")]));
    add(Entry::new("yarn-v1", JS, "yarn cache", "Downloaded packages; yarn fetches them again.", Safe, vec![caches.join("Yarn")])
        .tool(host.tool("yarn", &["yarn"], &["cache", "clean"]))
        .blocked_by(&[Blocker::Installing("yarn")]));
    add(Entry::new("yarn-berry", JS, "yarn berry cache", "Global package archives; yarn fetches them again.", Safe, vec![h.join(".yarn/berry/cache")])
        .blocked_by(&[Blocker::Installing("yarn")]));
    add(Entry::new("bun", JS, "bun cache", "Downloaded packages; bun fetches them again.", Safe, vec![h.join(".bun/install/cache")])
        .tool(host.tool("bun", &["bun"], &["pm", "cache", "rm"]))
        .blocked_by(&[Blocker::Installing("bun")]));
    add(Entry::new("nvm-cache", JS, "nvm download cache", "Node archives nvm downloaded; installed versions are unaffected.", Safe, vec![h.join(".nvm/.cache")]));
    let nvm = h.join(".nvm");
    let versions = child_dirs(&nvm.join("versions/node"));
    if let Some(default) = nvm_default(&nvm, &versions) {
        let active = nvm_active(host, &nvm.join("versions/node"));
        for (name, path) in versions.iter().filter(|(n, _)| *n != default && Some(n) != active.as_ref()) {
            add(Entry::new(&format!("nvm-node-{name}"), JS, &format!("Node {name}"), "An installed Node version other than the default; reinstalling means downloading it again.", Review, vec![path.clone()])
                .action(Action::Remove));
        }
    }

    // Package managers
    add(Entry::new("composer", PM, "composer cache", "Downloaded packages; composer fetches them again.", Safe, vec![caches.join("composer"), h.join(".composer/cache"), xdg.join("composer")])
        .tool(host.tool("composer", &["composer"], &["clear-cache"])));
    add(Entry::new("pip", PM, "pip cache", "Downloaded wheels; pip fetches them again.", Safe, vec![caches.join("pip")])
        .tool(host.tool("pip", &["pip", "pip3"], &["cache", "purge"])));
    add(Entry::new("uv", PM, "uv cache", "Downloaded and built packages; uv fetches them again.", Safe, vec![xdg.join("uv")])
        .tool(host.tool("uv", &["uv"], &["cache", "clean"])));
    add(Entry::new("poetry", PM, "poetry cache", "Downloaded packages; poetry fetches them again.", Safe, vec![caches.join("pypoetry/cache")]));
    add(Entry::new("homebrew", PM, "Homebrew downloads", "Downloaded bottles and casks; Homebrew fetches them again when needed.", Safe, vec![caches.join("Homebrew")]));

    // Rust
    add(Entry::new("cargo-registry", RUST, "cargo registry", "Crate downloads and unpacked sources; re-downloading them is slow.", Review, vec![h.join(".cargo/registry/cache"), h.join(".cargo/registry/src")]));
    add(Entry::new("cargo-git", RUST, "cargo git checkouts", "Git dependencies; cargo clones them again.", Review, vec![h.join(".cargo/git")]));
    let rustup = h.join(".rustup");
    if let Some(default) = rustup_default(&rustup) {
        let mut keep = vec![default];
        keep.extend(host.rustup_active.clone());
        keep.extend(host.rustup_env.clone());
        keep.extend(rustup_overrides(&rustup));
        for (name, path) in child_dirs(&rustup.join("toolchains")).into_iter().filter(|(n, _)| !keep.iter().any(|k| is_default_toolchain(n, k))) {
            add(Entry::new(&format!("rustup-{name}"), RUST, &format!("Rust toolchain {name}"), "A toolchain other than the default; reinstalling it is a large download.", Review, vec![path])
                .action(Action::Remove));
        }
    }

    // Go
    add(Entry::new("go-build", GO, "Go build cache", "Compiled packages; the next build recompiles them.", Safe, vec![caches.join("go-build")])
        .tool(host.tool("go", &["go"], &["clean", "-cache"])));
    add(Entry::new("go-mod", GO, "Go module cache", "Downloaded modules; go fetches them again.", Safe, vec![h.join("go/pkg/mod")])
        .tool(host.tool("go", &["go"], &["clean", "-modcache"])));

    // JVM
    add(Entry::new("gradle", JVM, "Gradle caches", "Dependencies and build outputs; re-downloading them is slow.", Review, vec![h.join(".gradle/caches")])
        .blocked_by(&[Blocker::Gradle]));
    add(Entry::new("m2", JVM, "Maven repository", "Dependencies; re-downloading them is slow, and locally installed artifacts are lost.", Review, vec![h.join(".m2/repository")]));

    // Xcode
    let developer = lib.join("Developer");
    let xcode = Blocker::Comm("Xcode", &["Xcode"]);
    add(Entry::new("xcode-derived-data", XCODE, "Xcode DerivedData", "Build products and indexes; Xcode rebuilds them on the next build.", Safe, vec![developer.join("Xcode/DerivedData")])
        .blocked_by(&[xcode]));
    add(Entry::new("xcode-cache", XCODE, "Xcode cache", "Xcode's own download and documentation caches; it fetches them again.", Safe, vec![caches.join("com.apple.dt.Xcode")])
        .blocked_by(&[xcode]));
    add(Entry::new("xcode-simulator-caches", XCODE, "Simulator caches", "Dyld and runtime caches; the Simulator rebuilds them on next boot.", Safe, vec![developer.join("CoreSimulator/Caches")])
        .blocked_by(&[xcode, Blocker::Comm("Simulator", &["Simulator"])]));
    add(Entry::new("xcode-device-support", XCODE, "iOS DeviceSupport", "Debug symbols copied from devices; Xcode copies them again when a device connects, which is slow.", Review, vec![developer.join("Xcode/iOS DeviceSupport")])
        .blocked_by(&[xcode]));

    // Test tooling
    add(Entry::new("playwright", TEST, "Playwright browsers", "Browser builds for tests; each is a large download.", Review, vec![caches.join("ms-playwright")]));
    add(Entry::new("cypress", TEST, "Cypress binaries", "Cypress app builds; each is a large download.", Review, vec![caches.join("Cypress")]));
    add(Entry::new("puppeteer", TEST, "Puppeteer browsers", "Browser builds for automation; each is a large download.", Review, vec![xdg.join("puppeteer")]));

    // Browsers and editors
    add(Entry::new("chrome", APPS, "Chrome cache", "Page and media cache; Chrome rebuilds it as you browse.", Safe, vec![caches.join("Google/Chrome")])
        .blocked_by(&[Blocker::Comm("Chrome", &["Google Chrome"])]));
    add(Entry::new("chromium", APPS, "Chromium cache", "Page and media cache; Chromium rebuilds it as you browse.", Safe, vec![caches.join("Chromium")])
        .blocked_by(&[Blocker::Comm("Chromium", &["Chromium"])]));
    add(Entry::new("firefox", APPS, "Firefox cache", "Page and media cache; Firefox rebuilds it as you browse.", Safe, vec![caches.join("Firefox")])
        .blocked_by(&[Blocker::Comm("Firefox", &["firefox"])]));
    let code = lib.join("Application Support/Code");
    add(Entry::new("vscode", APPS, "VS Code caches", "Compiled-code and extension download caches; VS Code recreates them.", Safe,
        ["Cache", "CachedData", "CachedExtensionVSIXs", "Code Cache", "GPUCache"].iter().map(|d| code.join(d)).collect())
        .blocked_by(&[Blocker::Bundle("VS Code", &["Visual Studio Code.app"])]));
    for (name, path) in child_dirs(&caches.join("JetBrains")) {
        if !real_dir(&lib.join("Application Support/JetBrains").join(&name)) {
            add(Entry::new(&format!("jetbrains-{name}"), APPS, &format!("JetBrains {name} caches"), "Caches of an IDE version that is no longer installed.", Review, vec![path])
                .action(Action::Remove));
        }
    }

    // Small caches
    add(Entry::new("node-gyp", SMALL, "node-gyp headers", "Node headers for native builds; downloaded again when needed.", Safe, vec![caches.join("node-gyp")]));
    add(Entry::new("electron", SMALL, "Electron downloads", "Electron builds; downloaded again when needed.", Safe, vec![caches.join("electron")]));
    add(Entry::new("typescript", SMALL, "TypeScript cache", "Type-acquisition cache; rebuilt by the editor.", Safe, vec![caches.join("typescript")]));
    add(Entry::new("deno", SMALL, "Deno cache", "Downloaded modules; deno fetches them again.", Safe, vec![caches.join("deno")]));

    // Trash: emptied in place. Reading ~/.Trash needs Full Disk Access; without
    // it the folder looks empty to the scan and is not offered.
    add(Entry::new("trash", "Trash", "Trash", "Emptying it deletes these files for good.", Danger, vec![h.join(".Trash")]));
}
