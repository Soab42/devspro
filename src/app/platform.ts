/**
 * Which OS the app is running on, for the few places the UI speaks in that
 * OS's terms — an install command, an example path. Behaviour that differs by
 * OS belongs in the backend; this is only for words.
 *
 * Read from the user agent: WebView2 reports "Windows NT" on every Windows
 * build, WKWebView "Macintosh; Intel Mac OS X" on every Mac (Apple Silicon
 * included), and `navigator.platform` is deprecated.
 */
export const isWindows =
  typeof navigator !== "undefined" && /Windows/.test(navigator.userAgent);

export const isMac =
  typeof navigator !== "undefined" && /Macintosh|Mac OS X/.test(navigator.userAgent);

/** Neither Windows nor macOS: the Linux wording (apt, systemd, ~/.local). */
export const isLinux = !isWindows && !isMac;

/** An example absolute path under the user's home folder, for placeholders. */
export function examplePath(...parts: string[]): string {
  if (isWindows) return ["C:\\Users\\you", ...parts].join("\\");
  return [isMac ? "/Users/you" : "/home/you", ...parts].join("/");
}
