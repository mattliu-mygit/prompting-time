import { fireEvent, screen, waitFor, within } from "@testing-library/dom";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { SecretActions } from "../../app/store";
import type { SecretRow, SecretsView } from "../../bridge/types";
import { NO_STATUS_V2_WORK } from "../agents/statusV2";
import { axeViolations, render, settle } from "../../test/render";
import { noSecrets } from "../../test/plugins";
import { Secrets } from "./Secrets";
import { withSecrets } from "./secretsWork";

const VALUE = "invented-pasted-value-0001";
const NOW = Date.now();
const ago = (days: number) => String(Math.round(NOW / 1000 - days * 24 * 60 * 60));

function secret(overrides: Partial<SecretRow>): SecretRow {
  return {
    name: "EXAMPLE_TOKEN", usedBy: [], source: { kind: "paste" }, sourceText: null, sourceSha256: null, everySeconds: null,
    savedAt: null, expiresAt: null, status: "fresh", error: null, approvedHere: null, ...overrides,
  };
}

const command = { kind: "mac_command" as const, argv: ["example-cli", "token", "print --json"], jsonField: "credentials.token" };
const refresher = { kind: "cloud_refresher" as const, script: "curl -fsS https://tokens.example.com/refresh", hosts: ["tokens.example.com"], writes: ["EXAMPLE_REFRESH"] };

function view(): SecretsView {
  return {
    rows: [
      secret({ name: "EXAMPLE_TOKEN", usedBy: ["example-org/widgets setup"], source: command, everySeconds: 7 * 86400, savedAt: ago(8), status: "due", approvedHere: false }),
      secret({ name: "PT_BEARER_TOKEN", usedBy: ["the cloud instance"], source: { kind: "server" }, savedAt: ago(2) }),
      secret({ name: "REFRESHED_TOKEN", source: refresher, savedAt: ago(3), expiresAt: ago(-27), status: "failing", error: "it exited 3: the token [redacted] was refused" }),
    ],
    unmanaged: ["OTHER_TOKEN"],
  };
}

function renderSecrets() {
  const actions = { ...noSecrets(), listSecrets: vi.fn(async () => view()) } satisfies SecretActions;
  render(() => <Secrets actions={actions} />);
  return actions;
}

const row = (name: string) => within(screen.getByRole("listitem", { name }));

async function choose(name: string, item: string) {
  fireEvent.click(await screen.findByRole("button", { name: `Actions for ${name}` }));
  fireEvent.click(await screen.findByRole("menuitem", { name: item }));
  await waitFor(() => expect(screen.getByRole("alertdialog")).toBeInTheDocument());
}

describe("Secrets", () => {
  it("lists each secret with what uses it, its source, its save and expiry, and its status, and adopts one of Forge's", async () => {
    const actions = renderSecrets();
    await screen.findByRole("listitem", { name: "EXAMPLE_TOKEN" });
    expect(row("EXAMPLE_TOKEN").getByText("Used by example-org/widgets setup · Mac command example-cli · saved 8 d ago")).toBeInTheDocument();
    expect(row("EXAMPLE_TOKEN").getByText("Due")).toBeInTheDocument();
    expect(row("PT_BEARER_TOKEN").getByText("Used by the cloud instance · Set when the cloud was deployed · saved 2 d ago")).toBeInTheDocument();
    expect(row("REFRESHED_TOKEN").getByText("Cloud refresher · saved 3 d ago · expires in 27 d")).toBeInTheDocument();
    expect(row("REFRESHED_TOKEN").getByText("it exited 3: the token [redacted] was refused")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Actions for PT_BEARER_TOKEN" })).toBeNull();
    expect(await axeViolations()).toEqual([]);

    fireEvent.click(screen.getByRole("button", { name: "Adopt OTHER_TOKEN" }));
    await waitFor(() => expect(actions.saveSecretSource).toHaveBeenCalledWith({ name: "OTHER_TOKEN", source: { kind: "paste" }, everySeconds: null }));
  });

  it("shows the whole command before this Mac approves it", async () => {
    const actions = renderSecrets();
    await screen.findByRole("listitem", { name: "EXAMPLE_TOKEN" });
    fireEvent.click(row("EXAMPLE_TOKEN").getByRole("button", { name: "Approve on this Mac" }));
    flush();
    const dialog = within(screen.getByRole("alertdialog"));
    expect(dialog.getByLabelText("What runs")).toHaveTextContent("example-cli token 'print --json' (its JSON's credentials.token)");
    fireEvent.click(dialog.getByRole("button", { name: "Approve" }));
    await waitFor(() => expect(actions.approveSecret).toHaveBeenCalledWith({ name: "EXAMPLE_TOKEN", source: command }));
  });

  it("takes a value in a hidden field and never shows it", async () => {
    const actions = renderSecrets();
    await choose("EXAMPLE_TOKEN", "Set value…");
    const field = screen.getByLabelText("Value") as HTMLInputElement;
    expect(field.type).toBe("password");
    fireEvent.input(field, { target: { value: VALUE } });
    flush();
    fireEvent.click(screen.getByRole("button", { name: "Save to Forge" }));
    await waitFor(() => expect(actions.setSecretValue).toHaveBeenCalledWith({ name: "EXAMPLE_TOKEN", value: VALUE }));
    await settle();
    expect(screen.queryByRole("alertdialog")).toBeNull();
    expect(document.body.innerHTML).not.toContain(VALUE);
  });

  it("adds a cloud refresher only after showing its whole script and hosts", async () => {
    const actions = renderSecrets();
    fireEvent.click(await screen.findByRole("button", { name: "Add a secret" }));
    flush();
    const dialog = within(screen.getByRole("alertdialog"));
    fireEvent.input(dialog.getByLabelText("Name"), { target: { value: "NEW_TOKEN" } });
    fireEvent.change(dialog.getByLabelText("Its value comes from"), { target: { value: "cloud_refresher" } });
    flush();
    fireEvent.input(dialog.getByLabelText("Script"), { target: { value: refresher.script } });
    fireEvent.input(dialog.getByLabelText("Hosts it reaches"), { target: { value: "tokens.example.com" } });
    fireEvent.input(dialog.getByLabelText("Secrets it also writes"), { target: { value: "EXAMPLE_REFRESH" } });
    fireEvent.input(dialog.getByLabelText("Refresh every"), { target: { value: "30" } });
    flush();
    expect(dialog.getByLabelText("What runs")).toHaveTextContent(`${refresher.script} reaches: tokens.example.com writes: EXAMPLE_REFRESH`);
    fireEvent.click(dialog.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(actions.saveSecretSource).toHaveBeenCalledWith({ name: "NEW_TOKEN", source: refresher, everySeconds: 30 * 86400 }));
    expect(actions.setSecretValue).not.toHaveBeenCalled();
  });

  it("deletes Forge's value too only when asked", async () => {
    const actions = renderSecrets();
    await choose("REFRESHED_TOKEN", "Delete…");
    const dialog = within(screen.getByRole("alertdialog"));
    fireEvent.click(dialog.getByRole("checkbox"));
    flush();
    fireEvent.click(dialog.getByRole("button", { name: "Delete" }));
    await waitFor(() => expect(actions.deleteSecret).toHaveBeenCalledWith({ name: "REFRESHED_TOKEN", fromForge: true }));
  });
});

describe("withSecrets", () => {
  it("lists in Needs you each stale or failing secret, and each due one this Mac hasn't approved", () => {
    const rows = [
      ...view().rows,
      secret({ name: "STALE_TOKEN", status: "stale" }),
      secret({ name: "APPROVED_TOKEN", source: command, status: "due", approvedHere: true }),
    ];
    const work = withSecrets(NO_STATUS_V2_WORK, { rows, unmanaged: [] });
    expect(work.needsYou.flatMap(({ items }) => items.map(({ title, dot }) => [title, dot]))).toEqual([
      ["Approve to refresh EXAMPLE_TOKEN", "attention"],
      ["REFRESHED_TOKEN's refresh failed", "error"],
      ["STALE_TOKEN is stale", "attention"],
    ]);
    expect(withSecrets(NO_STATUS_V2_WORK, null)).toBe(NO_STATUS_V2_WORK);
  });
});
