import { fireEvent, screen } from "@testing-library/dom";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import { render, settle } from "../test/render";
import { NewConversationDialog } from "./NewConversationDialog";

function renderDialog() {
  const onCreate = vi.fn(async () => {});
  render(() => (
    <NewConversationDialog cloud="off" instance="local" recentFolders={[]} pickProjectDirectory={vi.fn()} inspectProject={vi.fn()}
      onCancel={vi.fn()} onCreate={onCreate} onCreated={vi.fn()} />
  ));
  fireEvent.click(screen.getByRole("button", { name: "Advanced" }));
  flush();
  return { onCreate, profile: () => screen.getByLabelText<HTMLSelectElement>("Routing profile") };
}

describe("NewConversationDialog", () => {
  it("starts the routing profile on the last Auto choice made in a composer", async () => {
    localStorage.setItem("prompting-time.composer-choice", JSON.stringify({ kind: "auto", profile: "usageBalance" }));
    const { onCreate, profile } = renderDialog();
    expect(profile()).toHaveValue("usageBalance");
    fireEvent.click(screen.getByRole("button", { name: /^No folder/ }));
    await settle();
    expect(onCreate).toHaveBeenCalledWith(expect.objectContaining({ routingProfile: "usageBalance" }));
  });

  it("starts on Best fit when the last choice was a provider, or there is none", () => {
    localStorage.setItem("prompting-time.composer-choice", JSON.stringify({ kind: "provider", provider: "claude" }));
    expect(renderDialog().profile()).toHaveValue("bestFit");
  });

  it("offers Best fit and Usage balance, and starts an older build's remembered Balanced on Best fit", () => {
    localStorage.setItem("prompting-time.composer-choice", JSON.stringify({ kind: "auto", profile: "balanced" }));
    const { profile } = renderDialog();
    expect([...profile().options].map((option) => option.textContent)).toEqual(["Best fit", "Usage balance"]);
    expect(profile()).toHaveValue("bestFit");
    expect(profile()).toHaveAccessibleDescription("Keeps the conversation's AI, else the least used");
  });
});
