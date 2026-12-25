import { createEffect, createMemo, createSignal, Show, untrack } from "solid-js";
import { Button, ConfirmDialog, Markdown, ShieldIcon } from "solid-ditto";
import { AgentPicker, Composer as ChatComposer, ComposerChip, ContextRing, readableModel, shortModel, type AgentChoice } from "solid-ditto/chat";
import type { ContextBudget, ConversationSummary, ProviderId, ProviderInstallation, RoutingProfile, ThinkingPreference } from "../../bridge/types";
import { createSnapshot, type AppStore, type ConversationActions } from "../../app/store";
import { readComposerChoice, saveComposerChoice } from "../../app/preferences";
import { providerNames } from "../../bridge/providerNames";
import { EditIcon, PreviewIcon } from "./composerIcons";

type ProviderChoice = "auto" | ProviderId;
type PendingInterruption = { choice: ProviderId | "interrupt"; provider: ProviderId; runId: string };

type ComposerProps = {
  /** One Composer writes to one conversation; the caller makes a new one for another conversation. */
  conversation: ConversationSummary;
  providers: readonly ProviderInstallation[];
  routingProfile: RoutingProfile;
  actions: Pick<ConversationActions, "interruptRun">;
  store: AppStore;
  onMutation(): void | Promise<void>;
  /** Called with true while the interruption dialog is open, so the app can make itself inert. */
  onModalChange?(open: boolean): void;
  messageRef?: (element: HTMLTextAreaElement) => void;
  /** Set to ask for focus in the message; the composer calls onFocusHandled once it has it. */
  focusRequested?: boolean;
  onFocusHandled?(): void;
};

const profileNames: Record<RoutingProfile, string> = { balanced: "Balanced", bestFit: "Best fit", usageBalance: "Usage balance" };
/** The ways Auto routes, as router.rs chooses: Best fit and Balanced choose alike today. */
const ROUTING_PROFILES: { value: RoutingProfile; label: string; description: string }[] = [
  { value: "bestFit", label: profileNames.bestFit, description: "Keeps the conversation's AI, else the least used" },
  { value: "balanced", label: profileNames.balanced, description: "Routes as Best fit does" },
  { value: "usageBalance", label: profileNames.usageBalance, description: "The least used AI each turn" },
];
/** The context sizes Prompting Time offers, in tokens; not Ditto's CONTEXT_BUDGETS, which are eevee-chat's per AI. */
const COMPOSER_CONTEXT_BUDGETS = [200000, 300000, 400000, 500000];
/** Prompting Time's thinking choices that aren't a model's effort: the picker lists them first. */
const THINKING_EFFORTS = [
  { value: "auto", label: "Auto", description: "Picks the effort for each turn" },
  { value: "providerDefault", label: "Provider default", description: "Your CLI's own setting" },
];
/**
 * How each AI runs, as the eevee adapter starts it (`providers/eevee.rs`): Claude and Devin at
 * eevee's `ask`, each call their settings don't allow waiting for an approval in the timeline;
 * Codex at `auto`, on-request in its workspace-write sandbox. The chip only reports it.
 */
const MODES: Record<ProviderId, { label: string; title: string }> = {
  claude: { label: "Asks first", title: "Claude asks you here before each command or edit its own settings don't already allow." },
  devin: { label: "Asks first", title: "Devin asks you here before each command or edit its own settings don't already allow." },
  codex: { label: "Workspace sandbox", title: "Codex writes only in the chat's folder, in its sandbox, and asks you here before going past it." },
};
/** eevee's limit: Codex's shared app-server on this Mac keeps the model it started with. */
const CODEX_ON_MAC = "On this Mac, Codex runs the model it started with: a chosen model applies only on the cloud instance.";
/** The Model group's Default row for Codex on this Mac, the one row it offers there. */
const CODEX_DEFAULT_ON_MAC = { description: "On this Mac, Codex runs the model it started with; a model chosen here applies only on the cloud instance" };

/**
 * The message editor under a conversation's timeline. The draft, provider choice, and preview live
 * in the store under the conversation, so they survive switching away. Send starts a turn, Steer
 * adds direction to a running one where the provider supports it, and Interrupt stops a run after a
 * confirmation; Esc in the message stops it at once. Switching provider during a run asks to
 * interrupt it first.
 *
 * The bottom row is Trubbish's: on the left, a read-only chip saying how the AI runs, then Preview;
 * by Send, Ditto's ContextRing, how full the context is, whose popover sets the size it compacts
 * at, then the compact AgentPicker, which chooses Auto and its routing profile, or an AI and its
 * model, and the thinking effort. Each is saved for the next turn. Until a turn reports the context
 * the ring is empty, its popover still offering "Compacts at". A new conversation starts from the
 * last choice made in any composer.
 */
export function Composer(props: ComposerProps) {
  const conversationId = untrack(() => props.conversation.id);
  const snapshot = createSnapshot(untrack(() => props.store));
  const store = untrack(() => props.store);
  const [pendingInterruption, setPendingInterruption] = createSignal<PendingInterruption | null>(null);
  const [interruptRequestedFor, setInterruptRequestedFor] = createSignal<string | null>(null);
  const [localSubmitting, setSubmitting] = createSignal(false);
  const [localError, setError] = createSignal<string | null>(null);
  // A model or routing profile on its way to the store, shown while it saves; the store keeps no
  // pending state for them.
  const [modelSave, setModelSave] = createSignal<{ ai: ProviderId; model: string | null } | null>(null);
  const [profileSave, setProfileSave] = createSignal<RoutingProfile | null>(null);
  const [refreshing, setRefreshing] = createSignal(false);
  let messageField: HTMLTextAreaElement | undefined;
  let pickerBox: HTMLFieldSetElement | undefined;
  // Focus to restore once nothing blocks it: the message after a send or after preview, and a
  // composer control after the interruption dialog closes.
  let restoreDraftFocus = false;
  let restoreFocus = false;
  // A conversation no turn has run in starts from the last choice, read as the composer opens.
  const remembered = readComposerChoice();
  const startsNew = untrack(() => props.conversation.provider === null && props.conversation.currentRunId === null);

  const text = () => snapshot().draftsById[conversationId]?.text ?? "";
  const submission = () => snapshot().submissionsById[conversationId];
  const thinkingSave = () => snapshot().thinkingSavesById[conversationId];
  const contextBudgetSave = () => snapshot().contextBudgetSavesById[conversationId];
  const thinkingPreference = () => thinkingSave()?.preference ?? props.conversation.thinkingPreference;
  const contextBudget = () => contextBudgetSave()?.preference ?? props.conversation.contextBudget;
  const preview = () => snapshot().composerViewsById[conversationId]?.preview ?? false;
  // Keeps the choice shown with the preview, so a remembered provider stays once the view exists.
  const setPreview = (next: boolean) => store.setComposerView(conversationId, { preview: next, choice: untrack(choice) });
  const startingChoice = (): ProviderChoice => {
    const { canSend, canRoute } = props.conversation.capabilities;
    if (!startsNew || remembered?.kind !== "provider" || !canSend || !canRoute) return "auto";
    return props.providers.some(({ id, available }) => id === remembered.provider && available) ? remembered.provider : "auto";
  };
  const choice = (): ProviderChoice => snapshot().composerViewsById[conversationId]?.choice ?? submission()?.providerOverride ?? startingChoice();
  const setChoice = (next: ProviderChoice) => store.setComposerView(conversationId, { choice: next });
  const submitting = () => localSubmitting() || submission()?.pending === true;
  const error = () => localError() ?? contextBudgetSave()?.error ?? thinkingSave()?.error ?? submission()?.error ?? null;
  const retrying = () => submission()?.command != null && submission()?.error !== null;

  const runStatus = () => props.conversation.runStatus;
  const rootTurnActive = () => props.conversation.currentRunId !== null && (runStatus() === "queued" || runStatus() === "running" || runStatus() === "waiting");
  const descendantOnlyActive = () => props.conversation.currentRunId !== null && !rootTurnActive()
    && (props.conversation.rollupStatus === "active" || props.conversation.rollupStatus === "needsAttention");
  const active = () => rootTurnActive() || descendantOnlyActive();
  /** The turn waits on the user's answer to a request in the timeline above, such as an approval. */
  const waitingOnYou = () => props.conversation.currentRunId !== null && runStatus() === "waiting";
  /** Moves the focus to the request's first control: the newest pending one's, else the first on screen. */
  function goToRequest() {
    const id = props.conversation.newestPendingApprovalId;
    const card = (id ? document.querySelector(`[data-approval-id="${CSS.escape(id)}"]`) : null) ?? document.querySelector("[data-approval-id]");
    const control = card?.querySelector<HTMLElement>("button, [href], input, textarea, select");
    control?.focus();
  }
  const interruptionPending = () => props.conversation.currentRunId !== null && props.conversation.currentRunId === interruptRequestedFor();
  const currentProvider = () => props.providers.find(({ id }) => id === props.conversation.provider);
  const canSteer = () => props.conversation.capabilities.canSend && runStatus() === "running" && !retrying() && !interruptionPending()
    && currentProvider()?.capabilities.includes("steering") === true;
  const canInterrupt = () => props.conversation.capabilities.canInterrupt && currentProvider()?.capabilities.includes("interruption") === true;
  // Interrupt shows for a root turn the conversation can interrupt; it is off while the provider can't.
  const showsInterrupt = () => props.conversation.capabilities.canInterrupt && rootTurnActive() && !interruptionPending();
  const dialogOpen = () => pendingInterruption() !== null;
  // A setting on its way: the picker waits, and so does Send, whose turn would miss it.
  const settingSaving = () => !!thinkingSave()?.pending || !!contextBudgetSave()?.pending || modelSave() !== null || profileSave() !== null;
  const canSubmit = () => props.conversation.capabilities.canSend && !submitting() && !settingSaving()
    && !!text().trim() && (!active() || canSteer() || retrying()) && !dialogOpen();
  // Another AI waits while a child conversation runs or an interruption is pending.
  const switchBlocked = () => submitting() || descendantOnlyActive() || interruptionPending();
  const configuration = () => (choice() === "auto" || choice() === props.conversation.provider ? props.conversation.thinkingConfiguration : null);
  const effortChoices = () => [...new Set(["low", "medium", "high", ...(configuration()?.supportedEfforts ?? [])])];
  const savedLevel = () => {
    const preference = thinkingPreference();
    return preference?.kind === "manual" ? preference.level : null;
  };
  const unreportedChoice = () => {
    const level = savedLevel();
    if (level === null) return false;
    const reported = configuration();
    return reported ? !reported.supportedEfforts.includes(level) : !effortChoices().includes(level);
  };
  // The levels to offer, with a saved one the provider doesn't report, so it stays visible.
  const levels = () => {
    const saved = savedLevel();
    return saved && !effortChoices().includes(saved) ? [...effortChoices(), saved] : effortChoices();
  };
  const activeName = () => (props.conversation.provider ? providerNames[props.conversation.provider] : "provider");
  const submitLabel = () => (submitting() ? "Working…" : canSteer() ? `Steer ${activeName()}` : retrying() ? "Retry send" : "Send");

  // The AI the picker shows: the one chosen, or while Auto routes, the one it ran last.
  const pickerAi = createMemo((): ProviderId => {
    const chosen = choice();
    if (chosen !== "auto") return chosen;
    return props.conversation.provider ?? props.providers.find(({ available }) => available)?.id ?? props.providers[0]?.id ?? "codex";
  });
  const pickerModel = (ai: ProviderId) => {
    const saving = modelSave();
    return saving?.ai === ai ? (saving.model ?? undefined) : props.conversation.modelChoices?.[ai];
  };
  const chosenBudget = () => {
    const budget = contextBudget();
    return budget.kind === "tokens" ? budget.tokens : undefined;
  };
  // How full the context is; null until a turn reports it, when the ring is empty.
  const context = () => props.conversation.context ?? null;
  // The size it compacts at is the ring's, so the picker's choice carries none.
  const pickerChoice = createMemo((): AgentChoice => {
    const ai = pickerAi();
    const model = pickerModel(ai);
    return { ai, ...(model ? { model } : {}), effort: effortOf(thinkingPreference()) };
  });
  /**
   * Whether the picker shows Codex for a chat on this Mac, whose shared app-server runs the model it
   * started with whatever is chosen (the core's set_model_choice): its Model group offers Default
   * alone, which says so, rather than models that would do nothing.
   */
  const codexOnMac = () => pickerAi() === "codex" && props.conversation.instance === "local";
  const pickerChoices = () => {
    const listed = snapshot().modelChoicesByProvider[pickerAi()];
    return listed && codexOnMac() ? { ...listed, families: [] } : listed;
  };
  // Whether the chosen model is in the AI's list, so the picker offers its own efforts.
  const modelListed = () => {
    const { model } = pickerChoice();
    return !!model && !!pickerChoices()?.families.some((family) => family.options.some((option) => option.model === model));
  };
  // A level needs no model: until the AI's model is one the list has, the levels show with Auto and
  // Provider default, as Auto's efforts do. Devin's model carries its effort, so it takes no level.
  const extraEfforts = () => (choice() === "auto" || pickerAi() === "devin" || modelListed()
    ? THINKING_EFFORTS
    : [...THINKING_EFFORTS, ...levels().map((level) => ({ value: level, label: effortName(level) }))]);
  const pickerBusy = () => submitting() || settingSaving();
  // Why another AI, or Auto, can't be chosen now.
  const switchReason = () => (interruptionPending()
    ? `Available once ${activeName()} has stopped.`
    : descendantOnlyActive()
      ? "Active child conversations must finish before another turn or provider switch."
      : submitting() ? "Waiting for the message to send." : undefined);
  // How the AI runs: the one the picker shows, so while Auto routes, the one it ran last, else the one it would run.
  const mode = () => MODES[pickerAi()];

  /** What Auto ran last turn, for its face: "Claude Opus 5.5 High", what of it the turn said; before any turn, nothing. */
  const autoRan = () => {
    const provider = props.conversation.provider;
    if (!provider) return undefined;
    const configured = props.conversation.thinkingConfiguration;
    const effort = props.conversation.thinkingDecision?.requestedEffort ?? configured?.configuredEffort ?? null;
    return [providerNames[provider], ...(configured ? ranModel(provider, configured.model, effort) : effort ? [effortName(effort)] : [])].join(" ");
  };
  /**
   * The model and effort a turn ran, as Ditto's face names them: the AI's list's option at that
   * effort, else the model's family or its id in words with the effort after, without a leading maker word.
   */
  const ranModel = (ai: ProviderId, model: string, effort: string | null): string[] => {
    const families = snapshot().modelChoicesByProvider[ai]?.families ?? [];
    const options = families.flatMap((family) => family.options).filter((option) => option.model === model && option.effort === effort);
    const option = options.find((candidate) => !candidate.fast) ?? options[0];
    if (option) return [shortModel(option.label)];
    const family = families.find((candidate) => candidate.options.some((listed) => listed.model === model));
    return [shortModel(family?.label ?? readableModel(model)), ...(effort ? [effortName(effort)] : [])];
  };
  const showsNotice = () => (!!error() && !pendingInterruption()) || unreportedChoice() || retrying();

  /**
   * The picker's tooltip: what the last turn ran, in words, then why; for Codex chosen on this Mac,
   * that a chosen model applies only on the cloud instance; and that a change waits while a turn runs.
   */
  const detail = (ai: ProviderChoice) => {
    const decision = props.conversation.thinkingDecision;
    const parts: string[] = [];
    if (decision) {
      const provider = props.conversation.provider;
      const configured = props.conversation.thinkingConfiguration;
      const effort = decision.requestedEffort ? `${effortName(decision.requestedEffort)} effort` : "its default effort";
      const cli = !configured
        ? "your CLI didn't say how it is set"
        : configured.configuredEffort !== null
          ? `your CLI is set to ${effortName(configured.configuredEffort)}`
          : "your CLI sets no effort";
      parts.push(`Last turn: ${decision.preference.kind === "auto" ? "Auto ran" : "ran"} ${provider ? providerNames[provider] : "the provider"} at ${effort}; ${cli}.`, decision.reason);
    }
    if (ai === "codex" && props.conversation.instance === "local") parts.push(CODEX_ON_MAC);
    if (active()) parts.push("Applies from the next turn.");
    return parts.join(" ") || undefined;
  };

  // Focus asked for by the app (the palette's Focus message, a new conversation). Preview ends first.
  createEffect(
    () => ({ requested: !!props.focusRequested && props.conversation.capabilities.canSend, preview: preview(), blocked: submitting() || dialogOpen() }),
    ({ requested, preview: previewing, blocked }) => {
      if (!requested || blocked) return;
      if (previewing) {
        setPreview(false);
        return;
      }
      messageField?.focus();
      untrack(() => props.onFocusHandled)?.();
    },
  );

  createEffect(
    () => ({ preview: preview(), blocked: submitting() || dialogOpen() }),
    ({ preview: previewing, blocked }) => {
      if (!restoreDraftFocus || previewing || blocked) return;
      restoreDraftFocus = false;
      messageField?.focus();
    },
  );

  createEffect(dialogOpen, (open) => {
    const onModalChange = untrack(() => props.onModalChange);
    onModalChange?.(open);
    return open ? () => onModalChange?.(false) : undefined;
  });

  // An interruption is pending only for the run it was asked for, while that run is active.
  createEffect(
    () => ({ runId: props.conversation.currentRunId, active: active(), requested: interruptRequestedFor() }),
    ({ runId, active: running, requested }) => {
      if (requested !== null && (runId !== requested || !running)) setInterruptRequestedFor(null);
    },
  );

  // A confirmation is for one run of one provider; it closes when that run ends or changes.
  createEffect(
    () => ({ pending: pendingInterruption(), rootActive: rootTurnActive(), runId: props.conversation.currentRunId, provider: props.conversation.provider }),
    ({ pending, rootActive, runId, provider }) => {
      if (!pending || (rootActive && runId === pending.runId && provider === pending.provider)) return;
      restoreFocus = true;
      setPendingInterruption(null);
    },
  );

  // After the dialog closes, put focus back on the composer in the next frame, after the dialog has
  // returned focus to where it was.
  createEffect(
    () => submitting() || dialogOpen(),
    (blocked) => {
      if (!restoreFocus || blocked) return;
      const frame = window.requestAnimationFrame(() => {
        restoreFocus = false;
        untrack(restoreComposerFocus);
      });
      return () => window.cancelAnimationFrame(frame);
    },
  );

  // Loads the models of the AI the picker shows, once each, as it comes to show it; a list that
  // failed to load is asked for again as the picker is next opened or shown on that AI.
  const asked = new Set<ProviderId>();
  function askModels(ai: ProviderId) {
    if (asked.has(ai)) return;
    asked.add(ai);
    const kept = snapshot().modelChoicesByProvider[ai];
    if (!kept) void loadChoices(ai, false);
    else if (kept.stale) void loadChoices(ai, true);
  }
  createEffect(
    () => (props.conversation.capabilities.canSend ? pickerAi() : null),
    (ai) => {
      if (ai !== null) untrack(() => askModels(ai));
    },
  );
  // The picker's button, clicked or focused to open it; not the menu's rows, such as Refresh.
  const askShownModels = (event: Event) => {
    if (props.conversation.capabilities.canSend && (event.target as Element).closest("button[aria-haspopup]")) askModels(pickerAi());
  };

  // A new conversation that starts on the remembered provider takes its model too, unless it has one.
  let rememberedModelApplied = false;
  createEffect(startingChoice, (start) => {
    if (rememberedModelApplied || start === "auto" || remembered?.kind !== "provider" || !remembered.model) return;
    rememberedModelApplied = true;
    const chosenHere = untrack(() => snapshot().composerViewsById[conversationId]?.choice) !== undefined;
    const hasModel = untrack(() => props.conversation.modelChoices?.[start]) !== undefined;
    if (!chosenHere && !hasModel) void saveModel(start, remembered.model);
  });

  /**
   * Reads the AI's models; a list over an hour old is read again with a refresh, which waits for
   * the CLI. A list that can't be read leaves the choice as it is, and says why only when the user
   * asked with Refresh.
   */
  async function loadChoices(ai: ProviderId, refresh: boolean) {
    if (refresh) setRefreshing(true);
    try {
      const choices = await store.loadModelChoices(ai, refresh);
      if (!refresh && choices?.stale) void loadChoices(ai, true);
    } catch (reason) {
      if (!refresh) asked.delete(ai);
      if (refresh) setError(`${providerNames[ai]}'s models could not be read: ${reason instanceof Error ? reason.message : "try again"}`);
    } finally {
      if (refresh) setRefreshing(false);
    }
  }

  /** Keeps the choice for the next new conversation: Auto with its profile, or the AI and its model. */
  function rememberChoice(next: ProviderChoice) {
    if (next === "auto") saveComposerChoice({ kind: "auto", profile: profileSave() ?? props.routingProfile });
    else {
      const model = props.conversation.modelChoices?.[next];
      saveComposerChoice(model ? { kind: "provider", provider: next, model } : { kind: "provider", provider: next });
    }
  }

  /** The user chose a model or an effort in the picker: each saves for the next turn. */
  function chooseInPicker(next: AgentChoice) {
    if (pickerBusy() || !props.conversation.capabilities.canSend) return;
    setError(null);
    const now = pickerChoice();
    if (next.effort !== undefined && next.effort !== now.effort) void store.setThinkingPreference(conversationId, preferenceOf(next.effort));
    if (next.ai === now.ai && next.model !== now.model) void saveModel(next.ai, next.model ?? null);
  }

  /** The user chose the size the context compacts at in the ring's popover; undefined is the AI's default. */
  function chooseBudget(size: number | undefined) {
    if (pickerBusy() || !props.conversation.capabilities.canSend || size === chosenBudget()) return;
    setError(null);
    const budget: ContextBudget = size === undefined ? { kind: "providerDefault" } : { kind: "tokens", tokens: size };
    void store.setContextBudget(conversationId, budget);
  }

  async function saveModel(ai: ProviderId, model: string | null) {
    setModelSave({ ai, model });
    try {
      await store.setModelChoice(conversationId, ai, model);
      if (choice() === ai) saveComposerChoice(model ? { kind: "provider", provider: ai, model } : { kind: "provider", provider: ai });
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : "The model could not be saved.");
    } finally {
      setModelSave(null);
    }
  }

  async function saveProfile(profile: RoutingProfile) {
    if (pickerBusy() || profile === (profileSave() ?? props.routingProfile)) return;
    setError(null);
    setProfileSave(profile);
    try {
      await store.setRoutingProfile(conversationId, profile);
      saveComposerChoice({ kind: "auto", profile });
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : "The routing profile could not be saved.");
    } finally {
      setProfileSave(null);
    }
  }

  function restoreComposerFocus() {
    const picker = pickerBox?.querySelector<HTMLButtonElement>("button[aria-haspopup]");
    // The picker, unless another AI has to wait, as the provider select was off then.
    if (picker && !picker.disabled && !switchBlocked()) picker.focus();
    else if (preview()) {
      restoreDraftFocus = true;
      setPreview(false);
    } else messageField?.focus();
  }

  function selectProvider(next: ProviderChoice) {
    if (!props.conversation.capabilities.canSend || !props.conversation.capabilities.canRoute || switchBlocked()) return;
    if (next === choice()) return;
    const { currentRunId, provider } = props.conversation;
    if (active() && currentRunId && provider && next !== "auto" && next !== provider) {
      setPendingInterruption({ choice: next, provider, runId: currentRunId });
      return;
    }
    setChoice(next);
    rememberChoice(next);
    store.resetDraftCommand(conversationId);
  }

  function closeInterruptionDialog() {
    restoreFocus = true;
    setPendingInterruption(null);
  }

  async function confirmSwitch() {
    const pending = pendingInterruption();
    if (!props.conversation.capabilities.canSend || !pending || !rootTurnActive() || props.conversation.currentRunId !== pending.runId
      || props.conversation.provider !== pending.provider || submitting() || !canInterrupt()) return;
    const nextChoice = pending.choice === "interrupt" ? null : pending.choice;
    if (nextChoice) {
      const target = props.providers.find(({ id }) => id === nextChoice);
      if (!target?.available) {
        setPendingInterruption(null);
        setError(`${providerNames[nextChoice]} is unavailable: ${target?.diagnostic ?? "Check the provider installation and sign in."}`);
        restoreFocus = true;
        return;
      }
    }
    await interrupt(pending.runId, () => {
      if (nextChoice) {
        setChoice(nextChoice);
        rememberChoice(nextChoice);
      }
      restoreFocus = true;
      setPendingInterruption(null);
    });
  }

  /** Asks the provider to stop the run; accepted() runs once it agreed, before the conversation reloads. */
  async function interrupt(runId: string, accepted?: () => void) {
    setSubmitting(true);
    setError(null);
    try {
      await props.actions.interruptRun({ conversationId, runId });
      setInterruptRequestedFor(runId);
      accepted?.();
      await props.onMutation();
    } catch (reason) {
      setError(messageFor(reason));
    } finally {
      setSubmitting(false);
    }
  }

  async function submitDraft() {
    if (!canSubmit()) return;
    const provider = choice() === "auto" ? null : (choice() as ProviderId);
    // The choice the turn ran with stays the composer's, a remembered one included.
    setChoice(choice());
    setSubmitting(true);
    setError(null);
    try {
      if (!(await store.submitDraft(conversationId, provider, canSteer() ? props.conversation.currentRunId : null))) return;
      setPreview(false);
      restoreDraftFocus = true;
      await props.onMutation();
    } catch (reason) {
      setError(messageFor(reason));
    } finally {
      setSubmitting(false);
    }
  }

  const interruptionTitle = (pending: PendingInterruption) =>
    pending.choice === "interrupt" ? `Interrupt ${providerNames[pending.provider]}` : `Interrupt ${providerNames[pending.provider]} to switch provider`;
  const interruptionText = (pending: PendingInterruption) =>
    !canInterrupt()
      ? `${providerNames[pending.provider]} does not report interruption support. Wait for the active turn to finish before switching providers.`
      : pending.choice === "interrupt"
        ? `Stop the active ${providerNames[pending.provider]} run? Its completed activity will remain in the timeline.`
        : `Provider changes happen only between turns. Interrupt the active run before switching to ${providerNames[pending.choice]}.`;
  const interruptionConfirm = (pending: PendingInterruption) =>
    !canInterrupt() ? "Interruption unavailable" : pending.choice === "interrupt" ? `Interrupt ${providerNames[pending.provider]}` : `Interrupt and switch to ${providerNames[pending.choice]}`;
  const [rebuilding, setRebuilding] = createSignal(false);
  const [rebuildError, setRebuildError] = createSignal<string | null>(null);
  /** Try again on a chat read-only because its worktree couldn't be rebuilt; a rebuild that works makes the chat sendable, which redraws this as the composer. */
  async function rebuildWorktree() {
    setRebuilding(true);
    setRebuildError(null);
    try {
      const worktree = await store.rebuildWorktree(conversationId);
      if (worktree.kind === "notRebuilt") setRebuildError(`Still couldn't rebuild it: ${worktree.reason}.`);
    } catch (reason) {
      setRebuildError(reason instanceof Error ? reason.message : "The worktree could not be rebuilt.");
    } finally {
      setRebuilding(false);
    }
  }
  const [callingOff, setCallingOff] = createSignal(false);
  const [callOffError, setCallOffError] = createSignal<string | null>(null);
  /** Calls off the chat's move; one the other instance already took finishes instead, and the chat reads as moved. */
  async function callOffMove() {
    setCallingOff(true);
    setCallOffError(null);
    try {
      await store.cancelMove(conversationId);
    } catch (reason) {
      setCallOffError(reason instanceof Error ? reason.message : "The move could not be called off.");
    } finally {
      setCallingOff(false);
    }
  }
  // Keeps the dialog's words while it closes, after the pending interruption is gone.
  const shownInterruption = createMemo((previous: PendingInterruption | null | undefined) => pendingInterruption() ?? previous ?? null);

  return (
    <Show
      when={props.conversation.capabilities.canSend}
      fallback={
        <section class="composer composer-read-only" aria-label="Message composer">
          <p class="composer-explanation">
            {props.conversation.capabilities.unavailableReason ?? "This conversation is read-only."}
            <Show when={props.conversation.parentId !== null}><span> Captured activity may be incomplete.</span></Show>
          </p>
          <Show when={props.conversation.capabilities.canRebuildWorktree}>
            <div class="composer-retry">
              <Button disabled={rebuilding()} onClick={() => void rebuildWorktree()}>Try again</Button>
              <Show when={rebuildError()}>{(error) => <p role="alert" class="inline-error">{error()}</p>}</Show>
            </div>
          </Show>
          <Show when={props.conversation.handoff?.moved === false}>
            <div class="composer-retry">
              <Button disabled={callingOff()} onClick={() => void callOffMove()}>Call off the move</Button>
              <Show when={callOffError()}>{(error) => <p role="alert" class="inline-error">{error()}</p>}</Show>
            </div>
          </Show>
        </section>
      }
    >
      {/* Enter sends, Shift+Enter is a newline, ⌘/Ctrl+Enter also sends; never while an IME composes.
          Esc interrupts at once, as in Claude Code, Codex, Gemini CLI, and Zed, where the Interrupt button
          asks first, so the composer's own Esc, which presses Interrupt, is off. An open dialog or menu
          has the focus, so it takes Esc first.
          The box layout shows Interrupt only while `running`, in the send button's place, and the send button beside it
          only through onSteer once the box holds text; submitDraft steers or retries as the run allows, so onSteer is
          onSubmit under the same label, and the running hint, which would say Enter steers, stays off. */}
      <ChatComposer
        class="composer"
        label="Message composer"
        fieldLabel="Message"
        sendKey="enter"
        rows={2}
        value={text()}
        onInput={(value) => store.setDraft(conversationId, value)}
        onSubmit={() => void submitDraft()}
        textareaRef={(element) => {
          messageField = element;
          props.messageRef?.(element);
        }}
        escapeStops={false}
        onKeyDown={(event) => {
          const runId = props.conversation.currentRunId;
          if (event.key !== "Escape" || event.isComposing || event.keyCode === 229 || event.metaKey || event.ctrlKey || event.altKey || event.shiftKey) return;
          if (!showsInterrupt() || !canInterrupt() || !runId) return;
          event.preventDefault();
          if (event.repeat) return;
          // The message is disabled while the request runs; the focus comes back to it after.
          restoreDraftFocus = true;
          void interrupt(runId);
        }}
        disabled={submitting()}
        busy={submitting()}
        inert={dialogOpen()}
        placeholder={waitingOnYou() ? `Answer ${activeName()}'s request above first` : active() ? `Add direction for ${activeName()}` : "Ask Prompting Time…"}
        fieldHidden={preview()}
        top={preview() ? (
          <section class="composer-preview" aria-label="Message preview">
            <Show when={text()} fallback={<p class="empty-note">Nothing to preview.</p>}>
              <Markdown content={text()} />
            </Show>
          </section>
        ) : undefined}
        notice={showsNotice() ? (
          <>
            <Show when={error() && !pendingInterruption()}><p role="alert" class="inline-error">{error()}</p></Show>
            <Show when={unreportedChoice()}>
              <p class="composer-explanation">{effortName(savedLevel()!)} is not reported as supported for this provider/model. The saved choice is retained and dispatch will validate it.</p>
            </Show>
            <Show when={retrying()}>
              <p class="composer-explanation">Retry sends the original request with the thinking and context budget it had. Edit the message or choose another AI to start a new one.</p>
            </Show>
          </>
        ) : undefined}
        disabledReason={active() && !canSteer() && !retrying()
          ? interruptionPending()
            ? `Waiting for ${activeName()} to stop before another turn.`
            : descendantOnlyActive()
              ? "Active child conversations must finish before another turn or provider switch."
              : waitingOnYou()
                ? (
                  <>
                    {`${activeName()} is waiting for your answer to the request above.`}{" "}
                    <button type="button" class="composer-link" onClick={goToRequest}>Go to the request</button>
                  </>
                )
                : `${activeName()} cannot be steered in this state. Interrupt it or wait for the turn to finish.`
          : undefined}
        submitLabel={submitLabel()}
        submitDisabled={!canSubmit()}
        running={showsInterrupt()}
        onSteer={() => void submitDraft()}
        steerLabel={submitLabel()}
        runningHint=""
        onStop={showsInterrupt()
          ? () => {
            const { currentRunId, provider } = props.conversation;
            if (canInterrupt() && currentRunId && provider) setPendingInterruption({ choice: "interrupt", provider, runId: currentRunId });
          }
          : undefined}
        stopLabel={`Interrupt ${activeName()}`}
        stopDisabled={!canInterrupt()}
        toolbar={
          <>
            {/* Says how the AI runs; it only reports, so it takes no clicks. */}
            <ComposerChip class="composer-mode" icon={<ShieldIcon />} label={`Mode: ${mode().label}`} title={mode().title}>
              {mode().label}
            </ComposerChip>
            {/* A disabled fieldset turns off the chip's button; its box takes no room. */}
            <fieldset role="none" class="composer-controls" disabled={submitting()}>
              <ComposerChip
                icon={preview() ? <EditIcon /> : <PreviewIcon />}
                label={preview() ? "Edit Markdown" : "Preview Markdown"}
                onClick={() => {
                  if (submitting()) return;
                  if (preview()) restoreDraftFocus = true;
                  setPreview(!preview());
                }}
              />
            </fieldset>
          </>
        }
        toolbarEnd={
          <>
            {/* Empty until a turn reports the context; its popover offers Compacts at either way. Prompting Time
                doesn't know the size a CLI's own default compacts at, so it passes no defaultBudget. Off while a
                setting saves, as the picker is; its own box, so the picker's holds the picker alone. */}
            <fieldset role="none" class="composer-controls" disabled={pickerBusy()}>
              <ContextRing context={context()} budgets={COMPOSER_CONTEXT_BUDGETS} budget={chosenBudget()} onBudget={chooseBudget} />
            </fieldset>
            {/* Opening the picker, by pointer or keyboard, asks again for a model list that failed to load. */}
            <fieldset ref={pickerBox} role="none" class="composer-controls" disabled={pickerBusy()} onClick={askShownModels} onFocusIn={askShownModels}>
              <AgentPicker
                variant="compact"
                // Ditto's face names the model and effort; the default model names the AI too.
                showAi={!pickerChoice().model}
                ais={props.providers.map((provider) => ({
                  id: provider.id,
                  label: providerNames[provider.id],
                  disabled: !provider.available || switchBlocked() || !props.conversation.capabilities.canRoute,
                  description: provider.available ? undefined : (provider.diagnostic ?? "Unavailable"),
                }))}
                choice={pickerChoice()}
                choices={pickerChoices()}
                defaultModel={codexOnMac() ? CODEX_DEFAULT_ON_MAC : undefined}
                loading={refreshing()}
                onChoose={chooseInPicker}
                onSwitchAi={(ai) => selectProvider(ai)}
                onRefresh={() => void loadChoices(pickerAi(), true)}
                // The picker's own label is Auto's tooltip; with no Auto offered, the AI it shows has its own.
                title={props.conversation.capabilities.canRoute && choice() === "auto" ? undefined : detail(pickerAi())}
                extraEfforts={extraEfforts()}
                auto={props.conversation.capabilities.canRoute ? {
                  label: `Auto · ${autoRan() ?? profileNames[profileSave() ?? props.routingProfile]}`,
                  description: "Picks the AI for each turn",
                  chosen: choice() === "auto",
                  onChoose: () => selectProvider("auto"),
                  detail: detail("auto"),
                  efforts: levels(),
                  profiles: ROUTING_PROFILES,
                  profile: profileSave() ?? props.routingProfile,
                  onProfile: (profile) => void saveProfile(profile as RoutingProfile),
                  // Choosing Auto switches the AI, so it waits as the AIs do; once chosen, its profiles don't.
                  disabled: choice() !== "auto" && switchBlocked(),
                  disabledReason: switchReason(),
                } : undefined}
              />
            </fieldset>
          </>
        }
      />
      <ConfirmDialog
        open={dialogOpen()}
        busy={submitting()}
        confirmDisabled={!canInterrupt()}
        title={shownInterruption() ? interruptionTitle(shownInterruption()!) : ""}
        cancelLabel={`Keep ${shownInterruption() ? providerNames[shownInterruption()!.provider] : ""} running`}
        confirmLabel={shownInterruption() ? interruptionConfirm(shownInterruption()!) : ""}
        onConfirm={() => void confirmSwitch()}
        onCancel={closeInterruptionDialog}
      >
        <p>{shownInterruption() ? interruptionText(shownInterruption()!) : ""}</p>
        <Show when={error() && pendingInterruption()}>
          <p role="alert" class="inline-error">{error()}</p>
        </Show>
      </ConfirmDialog>
    </Show>
  );
}

function messageFor(reason: unknown) {
  return reason instanceof Error ? reason.message : "Prompting Time could not submit this request.";
}

/** The picker's effort for a thinking preference: Auto, Provider default, or the manual level. */
function effortOf(preference: ThinkingPreference): string {
  return preference.kind === "manual" ? preference.level : preference.kind;
}

/** The thinking preference for an effort the picker chose. */
function preferenceOf(effort: string): ThinkingPreference {
  return effort === "auto" || effort === "providerDefault" ? { kind: effort } : { kind: "manual", level: effort };
}

function effortName(level: string) {
  return level.charAt(0).toUpperCase() + level.slice(1);
}
