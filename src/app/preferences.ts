/**
 * Display preferences this device keeps across launches, such as the zoom and which sidebar
 * sections are open, in the webview's localStorage. They are optional: when storage is unavailable,
 * a read finds nothing and a save does nothing.
 */
export function readPreference(key: string): string | null {
  try {
    return window.localStorage.getItem(key);
  } catch {
    return null;
  }
}

export function savePreference(key: string, value: string): void {
  try {
    window.localStorage.setItem(key, value);
  } catch {
    // The preference is optional when storage is unavailable.
  }
}

const RUN_IN_CLOUD_PREFERENCE = "prompting-time.run-in-cloud";

/**
 * The left bar's "Run tasks in the cloud": whether the app is in the cloud instance, which New chat
 * starts on by default. This Mac keeps it; Slack has no switch.
 */
export function readRunInCloud(): boolean {
  return readPreference(RUN_IN_CLOUD_PREFERENCE) === "true";
}

export function saveRunInCloud(on: boolean): void {
  savePreference(RUN_IN_CLOUD_PREFERENCE, String(on));
}
