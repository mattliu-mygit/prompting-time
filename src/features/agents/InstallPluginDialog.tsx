import { createSignal, For, Show, untrack } from "solid-js";
import { Button, ConfirmDialog, TextField } from "solid-ditto";
import type { Instance, PluginAccessQuestion, PluginNeed, PluginSource } from "../../bridge/types";
import type { InstallKind } from "./PluginsSection";
import { needRisk } from "./needs";

type Props = {
  kind: InstallKind;
  /** The archive or folder the user picked; null for a release URL, which the dialog asks for. */
  path: string | null;
  /** The instance the plugin goes to, which downloads a release itself. */
  instance: Instance;
  /**
   * Installs the plugin with `access`, the needs the user allowed, or null before the user is asked,
   * telling `onProgress` each step of an upload. Resolves with the question about the plugin's needs
   * when it asks one, which installed nothing, else null once installed; a refused install throws
   * with the reason.
   */
  onInstall(source: PluginSource, access: PluginNeed[] | null, onProgress: (step: string) => void): Promise<PluginAccessQuestion | null>;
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
 * in the dialog. A plugin that asks for more than its own folders, such as files anywhere on the
 * cloud machine, installs nothing at first: the dialog then names each thing it asks for as a risk,
 * and installs it with access or without. An update asks only about what it adds, and declining
 * keeps the installed version. On the Mac, where plugins run as the user, one line says so instead.
 */
export function InstallPluginDialog(props: Props) {
  const kind = untrack(() => props.kind);
  const [url, setUrl] = createSignal("");
  const [sha256, setSha256] = createSignal("");
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  const [step, setStep] = createSignal<string | null>(null);
  const [question, setQuestion] = createSignal<PluginAccessQuestion | null>(null);
  const checksum = () => sha256().trim().toLowerCase();
  const source = (): PluginSource | null => {
    if (kind === "folder") return props.path === null ? null : { kind, path: props.path };
    if (!/^[0-9a-f]{64}$/.test(checksum())) return null;
    if (kind !== "release") return props.path === null ? null : { kind: "archive", path: props.path, sha256: checksum() };
    const where = url().trim();
    return /^https:\/\/\S+$/.test(where) ? { kind, url: where, sha256: checksum() } : null;
  };
  const downloader = () => (props.instance === "cloud" ? "The cloud instance downloads" : "Prompting Time downloads");

  async function install(access: PluginNeed[] | null) {
    const chosen = source();
    if (!chosen) return;
    setBusy(true);
    setError(null);
    try {
      const asked = await props.onInstall(chosen, access, setStep);
      if (asked) {
        setQuestion(asked);
        setBusy(false);
        setStep(null);
      }
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : "Prompting Time could not install the plugin.");
      setBusy(false);
      setStep(null);
    }
  }

  return (
    <Show when={question()} fallback={form()}>
      {(asked) => (
        <AccessStep
          question={asked()}
          busy={busy()}
          step={step()}
          error={error()}
          onAnswer={(access) => void install(access)}
          onCancel={() => props.onCancel()}
        />
      )}
    </Show>
  );

  function form() {
    return (
    <ConfirmDialog
      open
      title={TITLES[kind]}
      confirmLabel={kind === "upload" ? (busy() ? "Uploading…" : "Upload and install") : busy() ? "Installing…" : "Install"}
      busy={busy()}
      confirmDisabled={source() === null}
      onConfirm={() => void install(null)}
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
}

type AccessProps = {
  question: PluginAccessQuestion;
  busy: boolean;
  step: string | null;
  error: string | null;
  /** Installs with the needs the user allows. */
  onAnswer(access: PluginNeed[]): void;
  onCancel(): void;
};

/**
 * The install's second step, for a plugin that asks for something: each need as the risk it brings,
 * with Cancel, Install without access, and Install and allow; for an update, only what it adds, with
 * Keep <installed version> and Update and allow. On the Mac it says in one line that the plugin runs
 * as the user, with Cancel and Install, since allowing would change nothing there.
 */
function AccessStep(props: AccessProps) {
  const question = untrack(() => props.question);
  const update = question.replaces !== null;
  const title = update ? `Update ${question.title} ${question.replaces} → ${question.version}?` : `Install ${question.title} ${question.version}?`;
  const allow = question.ownUser ? (update ? "Update and allow" : "Install and allow") : update ? "Update" : "Install";
  return (
    <ConfirmDialog
      open
      title={title}
      confirmLabel={props.busy ? (update ? "Updating…" : "Installing…") : allow}
      cancelLabel={update ? `Keep ${question.replaces}` : "Cancel"}
      busy={props.busy}
      onConfirm={() => props.onAnswer(question.asks)}
      onCancel={() => props.onCancel()}
    >
      <Show
        when={question.ownUser}
        fallback={<p class="install-access-note">On this Mac, plugins run as you and can already read and delete your files; what {question.title} asks for applies only on a cloud machine.</p>}
      >
        <p>{update ? `New in this version, ${question.title} asks to:` : `${question.title} asks to:`}</p>
        <ul class="install-access-list" aria-label="What it asks for">
          <For each={question.asks}>
            {(need) => {
              const risk = needRisk(need, question.title);
              return (
                <li>
                  <strong>{risk.risk}</strong> {risk.detail}
                </li>
              );
            }}
          </For>
        </ul>
        <Show when={!update}>
          <p class="install-access-without">
            <Button disabled={props.busy} onClick={() => props.onAnswer([])}>Install without access</Button>
          </p>
        </Show>
      </Show>
      <Show when={props.step}>{(text) => <p class="install-progress" aria-live="polite">{text()}</p>}</Show>
      <Show when={props.error}>{(message) => <p role="alert" class="inline-error">{message()}</p>}</Show>
    </ConfirmDialog>
  );
}
