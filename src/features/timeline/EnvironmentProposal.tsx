import { createSignal, Show } from "solid-js";
import { Button } from "solid-ditto";
import type { EnvironmentProposal } from "../../bridge/types";

/**
 * The environment file proposed for a cloud task's repo, which has none: the task's agent waits
 * until Matt approves it, and nothing runs from it before, since its setup gets the repo's setup
 * secrets. Approve writes it where eevee reads it and starts the task; Cancel writes nothing and
 * fails the waiting turn. It names the image the task's sandbox starts from, which Prompting Time
 * can't check holds the agent CLIs, so the panel says it must.
 */
export function EnvironmentProposalPanel(props: { proposal: EnvironmentProposal; onAnswer(approve: boolean): Promise<void> }) {
  const [answering, setAnswering] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  async function answer(approve: boolean) {
    setAnswering(true);
    setError(null);
    try {
      await props.onAnswer(approve);
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : "The answer could not be sent.");
    } finally {
      setAnswering(false);
    }
  }
  return (
    <section class="environment-proposal" aria-label="Proposed environment file">
      <p class="composer-explanation">This repo has no environment file. Prompting Time proposes this one:</p>
      <pre class="environment-proposal-file" aria-label={`Environment file for ${props.proposal.repository}`}>{props.proposal.text}</pre>
      <Show when={props.proposal.image}>{(image) => <p class="composer-explanation">{`It starts from ${image()}, which must contain claude, codex and git.`}</p>}</Show>
      <div class="composer-retry">
        <Button disabled={answering()} onClick={() => void answer(true)}>Approve</Button>
        <Button disabled={answering()} onClick={() => void answer(false)}>Cancel</Button>
        <Show when={error()}>{(message) => <p role="alert" class="inline-error">{message()}</p>}</Show>
      </div>
    </section>
  );
}
