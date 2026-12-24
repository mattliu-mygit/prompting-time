import { readStorage, writeStorage } from "solid-ditto";

const RUN_IN_CLOUD_PREFERENCE = "prompting-time.run-in-cloud";

/**
 * The left bar's "Run tasks in the cloud": whether the app is in the cloud instance, which New chat
 * starts on by default. This Mac keeps it; Slack has no switch.
 */
export function readRunInCloud(): boolean {
  return readStorage(RUN_IN_CLOUD_PREFERENCE) === "true";
}

export function saveRunInCloud(on: boolean): void {
  writeStorage(RUN_IN_CLOUD_PREFERENCE, String(on));
}
