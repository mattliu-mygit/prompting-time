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
 * Settings' "Run tasks in the cloud": whether New chat starts on the cloud instance by default.
 * This Mac keeps it for now; it may move to the cloud instance, so Slack can switch it too.
 */
export function readRunInCloud(): boolean {
  return readPreference(RUN_IN_CLOUD_PREFERENCE) === "true";
}

export function saveRunInCloud(on: boolean): void {
  savePreference(RUN_IN_CLOUD_PREFERENCE, String(on));
}
