import { createSignal, Show, untrack } from "solid-js";
import { ConfirmDialog, TextField } from "solid-ditto";
import type { Instance, PluginSource } from "../../bridge/types";
import type { InstallKind } from "./PluginsSection";

type Props = {
  kind: InstallKind;
  /** The archive or folder the user picked; null for a release URL, which the dialog asks for. */
  path: string | null;
  /** The instance the plugin goes to, which downloads a release itself. */
  instance: Instance;
  /** Installs the plugin, telling `onProgress` each step of an upload; a refused install throws with the reason. */
  onInstall(source: PluginSource, onProgress: (step: string) => void): Promise<void>;
  onCancel(): void;
};

const TITLES: Record<InstallKind, string> = {
  release: "Install from a release URL",
  archive: "Install from a release archive",
  upload: "Upload an archive",
  folder: "Run a plugin folder in place",
};

/**
 * Installs a plugin from a release archive, downloaded from an https URL or on this Mac, checked
 * against the SHA-256 the user gives, or, for development, from a plugin folder that runs in place.
 * An archive on this Mac goes to the cloud instance in parts, which the dialog counts as they go.
 * The host checks the manifest and the programs the plugin needs, then starts it; a refusal stays
 * in the dialog.
 */
export function InstallPluginDialog(props: Props) {
  const kind = untrack(() => props.kind);
  const [url, setUrl] = createSignal("");
  const [sha256, setSha256] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [step, setStep] = createSignal<string | null>(null);
  const checksum = () => sha256().trim().toLowerCase();
  const source = (): PluginSource | null => {
    if (kind === "folder") return props.path === null ? null : { kind, path: props.path };
    if (!/^[0-9a-f]{64}$/.test(checksum())) return null;
    if (kind !== "release") return props.path === null ? null : { kind: "archive", path: props.path, sha256: checksum() };
    const where = url().trim();
    return /^https:\/\/\S+$/.test(where) ? { kind, url: where, sha256: checksum() } : null;
  };
  const downloader = () => (props.instance === "cloud" ? "The cloud instance downloads" : "Prompting Time downloads");

  async function install() {
    const chosen = source();
    if (!chosen) return;
    setBusy(true);
    setError(null);
    try {
      await props.onInstall(chosen, setStep);
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : "Prompting Time could not install the plugin.");
      setBusy(false);
      setStep(null);
    }
  }

  return (
    <ConfirmDialog
      open
      title={TITLES[kind]}
      confirmLabel={kind === "upload" ? (busy() ? "Uploading…" : "Upload and install") : busy() ? "Installing…" : "Install"}
      busy={busy()}
      confirmDisabled={source() === null}
      onConfirm={() => void install()}
      onCancel={() => props.onCancel()}
    >
      <p>
        {kind === "release"
          ? `${downloader()} the archive and installs it only if its SHA-256 matches, checks its manifest and the programs it needs, and starts it.`
          : kind === "archive"
            ? "Prompting Time installs the archive only if its SHA-256 matches, checks its manifest and the programs it needs, and starts it."
            : kind === "upload"
              ? "Prompting Time sends the archive to the cloud instance in checked parts, if its SHA-256 matches. The cloud instance then checks its manifest and the programs it needs, and starts it. An upload cut off sends only the missing parts when tried again."
            : "For developing a plugin: Prompting Time runs the folder where it is, checks its manifest and the programs it needs, and starts it now and whenever Prompting Time opens."}
      </p>
      <Show when={props.path}>{(path) => <p class="install-path"><code>{path()}</code></p>}</Show>
      <Show when={kind === "release"}>
        <TextField
          label="Release URL"
          hint="An https URL of the release's .tar.gz, such as a GitHub release asset."
          value={url()}
          spellcheck={false}
          autocomplete="off"
          disabled={busy()}
          onInput={(event) => setUrl(event.currentTarget.value)}
        />
      </Show>
      <Show when={kind !== "folder"}>
        <TextField
          label="SHA-256"
          hint="The archive's checksum, 64 hexadecimal digits, such as the ones in its .sha256 file."
          value={sha256()}
          spellcheck={false}
          autocomplete="off"
          disabled={busy()}
          onInput={(event) => setSha256(event.currentTarget.value)}
        />
      </Show>
      <Show when={step()}>{(text) => <p class="install-progress" aria-live="polite">{text()}</p>}</Show>
      <Show when={error()}>{(message) => <p role="alert" class="inline-error">{message()}</p>}</Show>
    </ConfirmDialog>
  );
}
