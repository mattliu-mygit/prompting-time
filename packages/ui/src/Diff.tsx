import { FileDiff, type DiffLineAnnotation, type DiffTokenEventBaseProps, type FileContents, type FileDiffMetadata, type FileDiffOptions } from "@pierre/diffs";
import { createEffect, createMemo, createSignal, Errored, For, onSettled, Show, untrack } from "solid-js";
import { Portal, type JSX } from "@solidjs/web";
import { DIFF_THEME, registerDiffTheme } from "./diffTheme";
import { excerptFile, type LineRange } from "./excerpt";

/** What Diff draws: a file's old and new contents, or one file of a parsed patch. */
export type DiffSource =
  | { oldFile: FileContents; newFile: FileContents; file?: never }
  | {
      /**
       * One file of a unified diff, from parsePatchFiles, for a page that keeps only the patch,
       * such as a review's diff.patch. Only the patch's hunks show; there is no context to expand.
       */
      file: FileDiffMetadata;
      oldFile?: never;
      newFile?: never;
    };

export type DiffProps<T> = DiffSource & DiffOptions<T>;

/**
 * A mark in the line-number gutter over a range of lines, such as a place a review asks you to look
 * at: the numbers take the warning color, the first carries `label`, and, with `onMark`, a click on
 * any of them calls it with `id`. Lines count as in `LineRange`.
 */
export interface DiffMark extends LineRange {
  id: string;
  label: string;
}

/**
 * Lines to scroll to and highlight, counted as in `LineRange`, or with `old` as the old file's
 * lines, for lines the change removed from a file it keeps, such as a function it deletes.
 */
export interface DiffTarget extends LineRange {
  old?: boolean;
}

/**
 * Lines of a file of a patch folded to their first line, which ends with `label`, such as
 * "▸ 12 more lines · Imports": the other lines' rows are hidden in both columns, with the removed
 * lines between them. With `open`, every line shows and the first line still ends with `label`,
 * such as "▾ Fold". Lines count as in `LineRange`.
 */
export interface DiffFold extends LineRange {
  label: string;
  open?: boolean;
}

/**
 * Characters of one line that take the CSS Custom Highlight `name`, which the `css` prop styles
 * with `::highlight(name)`: columns `start` to `end` (exclusive) of the new file's line `line`, or,
 * with `old`, of the old file's removed line. Highlights of the same name in several diffs on a page
 * share one Highlight. Browsers without the Highlight API (Safari before 17.2) draw nothing.
 */
export interface DiffHighlight {
  name: string;
  line: number;
  old?: boolean;
  start: number;
  end: number;
}

/** A clicked word of the code, as Pierre splits a line into tokens: its line, counted as in DiffHighlight, its columns, and its text. */
export interface DiffToken {
  line: number;
  old: boolean;
  start: number;
  end: number;
  text: string;
}

interface DiffOptions<T> {
  /** Side by side ("split", the default) or in one column ("unified"). */
  layout?: "split" | "unified";
  /**
   * Comment threads, each under one line. Keep each annotation's metadata object the same while
   * its content is the same: Pierre rebuilds an annotation whose metadata is a new object.
   */
  annotations?: readonly DiffLineAnnotation<T>[];
  /** A stable key for an annotation, such as its thread id. A thread keeps its state while its key stays. */
  annotationKey?: (annotation: DiffLineAnnotation<T>) => string;
  /** Draws one thread, once per key. The accessor returns the annotation's latest version. */
  renderAnnotation?: (annotation: () => DiffLineAnnotation<T>) => JSX.Element;
  /**
   * For a file of a patch, only these lines, each with up to three unchanged lines around it: line
   * excerpts, such as the lines a walkthrough shows for one step (see excerptFile).
   */
  excerpt?: readonly LineRange[];
  /** Marks in the line-number gutter; a click on a marked line's number calls `onMark`, and without it a mark is plain, with no pointer. */
  marks?: readonly DiffMark[];
  onMark?: (id: string) => void;
  /** Lines to scroll into view and highlight. A new object scrolls again; null highlights nothing. */
  target?: DiffTarget | null;
  /**
   * More CSS inside the diff's Shadow DOM, after Diff's own rules, such as colors for some lines.
   * Select lines with `diffLineSelector`; Pierre promises no other attribute.
   */
  css?: string;
  /** New lines of a file of a patch that each start a section, such as a function: a thin line above each, across both columns. */
  separators?: readonly number[];
  /** Folded lines, in a file of a patch; a click on a fold's first line calls `onFoldClick` with its `start`. */
  folds?: readonly DiffFold[];
  onFoldClick?: (start: number) => void;
  /** Characters to highlight, styled by `css`. */
  highlights?: readonly DiffHighlight[];
  /** Called for a click on a word of the code, unless the click ends a text selection. */
  onTokenClick?: (token: DiffToken) => void;
}

/** The gutter cell of line `line`, in one column or split: the new file's, or the old file's for a deleted file. */
function numberCell(line: number, deleted: boolean): string {
  const cell = `[data-column-number="${line}"]`;
  return deleted
    ? `:is([data-unified], [data-deletions]) ${cell}[data-line-type="change-deletion"]`
    : `:is([data-unified] ${cell}:not([data-line-type="change-deletion"]), [data-additions] ${cell})`;
}

/** The code row of line `line`, as numberCell picks its gutter cell. */
function codeRow(line: number, deleted: boolean): string {
  const row = `[data-line="${line}"]`;
  return deleted
    ? `:is([data-unified], [data-deletions]) ${row}[data-line-type="change-deletion"]`
    : `:is([data-unified] ${row}:not([data-line-type="change-deletion"]), [data-additions] ${row})`;
}

/**
 * A CSS selector, for Diff's `css`, for the new file's line `line`, in one column or in the right
 * column of a split diff, or, with `old`, the old file's removed line: its code (`part: "code"`, the
 * default) or its line number (`part: "number"`). Diff.test checks the attributes it relies on.
 */
export function diffLineSelector(line: number, options: { old?: boolean; part?: "code" | "number" } = {}): string {
  return options.part === "number" ? numberCell(line, options.old === true) : codeRow(line, options.old === true);
}

const linesOf = (range: LineRange) => Array.from({ length: Math.max(0, range.end - range.start + 1) }, (_, index) => range.start + index);

/**
 * The styles Pierre adds inside its Shadow DOM for the color scheme, the marks, and the target.
 * Pierre's unsafeCSS is the only way in, and it promises no compatibility, even in patch releases:
 * these rules lean on its data-column-number, data-line, and data-line-type attributes, which
 * Diff.test checks. The first rule makes the diff light or dark as the page is (base.css), where
 * Pierre would fix it to the themeType it is given.
 */
function markStyles(marks: readonly DiffMark[], target: DiffTarget | null, deleted: boolean): string {
  const rules = [
    ":host{color-scheme:inherit}",
    ...marks.flatMap((mark) => [
      `${linesOf(mark).map((line) => numberCell(line, deleted)).join(",")}{color:var(--s-warning);background-color:color-mix(in oklch,var(--s-warning) 16%,transparent);box-shadow:inset 2px 0 0 var(--s-warning)}`,
      `${numberCell(mark.start, deleted)}::before{content:${JSON.stringify(mark.label)};margin-inline-end:auto;padding-inline:4px;font-weight:600}`,
    ]),
  ];
  if (target) rules.push(`${linesOf(target).map((line) => codeRow(line, deleted || target.old === true)).join(",")}{background-color:color-mix(in oklch,var(--s-text) 9%,var(--diffs-bg))}`);
  return rules.join("\n");
}

/**
 * Pierre's row index of each row of a patch file, "<row in one column>,<row in a split diff>", the
 * data-line-index both columns' cells of a row share, with the new line the row sits at: its own
 * line, or, for a removed line, the new line after it.
 */
function rowsOf(file: FileDiffMetadata): { index: string; line: number; removed: boolean }[] {
  const rows: { index: string; line: number; removed: boolean }[] = [];
  for (const hunk of file.hunks) {
    let line = hunk.additionStart;
    let unified = hunk.unifiedLineStart;
    let split = hunk.splitLineStart;
    for (const content of hunk.hunkContent) {
      if (content.type === "context") {
        for (let index = 0; index < content.lines; index += 1) rows.push({ index: `${unified++},${split++}`, line: line++, removed: false });
      } else {
        for (let index = 0; index < content.deletions; index += 1) rows.push({ index: `${unified++},${split + index}`, line, removed: true });
        for (let index = 0; index < content.additions; index += 1) rows.push({ index: `${unified++},${split + index}`, line: line++, removed: false });
        split += Math.max(content.deletions, content.additions);
      }
    }
  }
  return rows;
}

/** The styles of separators and folds: a line above each separator's row and each fold's hidden rows, by Pierre's row index, and each fold's first line's label. */
function sectionStyles(file: FileDiffMetadata | null, separators: readonly number[], folds: readonly DiffFold[], clickable: boolean): string {
  if (!file || (folds.length === 0 && separators.length === 0)) return "";
  const rows = rowsOf(file);
  // A separator goes on its line's own row, below any removed lines above it.
  const above = rows.filter((row) => !row.removed && separators.includes(row.line)).map((row) => `[data-line-index="${row.index}"]`);
  const foldRules = folds.flatMap((fold) => {
    const first = codeRow(fold.start, false);
    const hidden = fold.open ? [] : rows.filter((row) => row.line > fold.start && row.line <= fold.end).map((row) => `[data-line-index="${row.index}"]`);
    return [
      ...(hidden.length > 0 ? [`${hidden.join(",")}{display:none}`] : []),
      `${first}::after{content:${JSON.stringify(`  ${fold.label}`)};color:var(--s-text-muted);font:500 11px var(--s-font-body);white-space:pre}`,
      ...(clickable ? [`${first}{cursor:pointer}`] : []),
    ];
  });
  return [...(above.length > 0 ? [`${above.join(",")}{border-top:1px solid var(--s-border-muted)}`] : []), ...foldRules].join("\n");
}

/** A range over columns start to end of a code row's text, which Pierre splits into token elements; null past its end. */
function rangeIn(row: Element, start: number, end: number): Range | null {
  const walker = row.ownerDocument.createTreeWalker(row, NodeFilter.SHOW_TEXT);
  const range = row.ownerDocument.createRange();
  let at = 0;
  let started = false;
  for (let node = walker.nextNode() as Text | null; node; node = walker.nextNode() as Text | null) {
    const length = node.data.length;
    if (!started && start < at + length) {
      range.setStart(node, start - at);
      started = true;
    }
    if (started && end <= at + length) {
      range.setEnd(node, end - at);
      return range;
    }
    at += length;
  }
  return null;
}

type HighlightRegistry = { highlights: { set(name: string, value: unknown): void; delete(name: string): void }; Highlight: new (...ranges: Range[]) => unknown };
/** The CSS Custom Highlight API, which colors ranges without changing the page's elements, or null. */
const highlightApi = (): HighlightRegistry | null => {
  const highlights = (globalThis.CSS as { highlights?: HighlightRegistry["highlights"] } | undefined)?.highlights;
  const Highlight = (globalThis as { Highlight?: HighlightRegistry["Highlight"] }).Highlight;
  return highlights && Highlight ? { highlights, Highlight } : null;
};

/** Each highlight name's ranges, by the diff that owns them: the page has one Highlight per name, which every diff adds its ranges to. */
const highlightOwners = new Map<string, Map<object, Range[]>>();

/** Replaces owner's ranges in the page's highlights with `ranges`, by name. */
function setHighlights(owner: object, ranges: ReadonlyMap<string, Range[]>) {
  const api = highlightApi();
  if (!api) return;
  for (const name of new Set([...highlightOwners.keys(), ...ranges.keys()])) {
    const owners = highlightOwners.get(name) ?? new Map<object, Range[]>();
    const mine = ranges.get(name);
    if (mine) owners.set(owner, mine);
    else if (!owners.delete(owner)) continue;
    if (owners.size === 0) {
      highlightOwners.delete(name);
      api.highlights.delete(name);
    } else {
      highlightOwners.set(name, owners);
      api.highlights.set(name, new api.Highlight(...[...owners.values()].flat()));
    }
  }
}

/** Where Pierre placed one annotation: the element under its line that the thread is drawn into. */
interface Placed<T> {
  annotation: DiffLineAnnotation<T>;
  element: HTMLElement;
}

/**
 * A file diff drawn by @pierre/diffs, from whole files or from one file of a patch, with comment threads drawn by this component's own Solid
 * tree. Pierre asks for an element per annotation and may rebuild it, for example when a thread is
 * inserted above it; each thread is a Portal keyed by `annotationKey`, so the same thread, with its
 * half-typed draft and checkboxes, moves into the new element. Each thread has its own error
 * boundary, because an uncaught error in Solid 2.0 stops every update in the app.
 */
export function Diff<T>(props: DiffProps<T>) {
  registerDiffTheme();
  let wrapper!: HTMLDivElement;
  let instance: FileDiff<T> | undefined;
  /** This diff, as the owner of its ranges in the page's shared highlights. */
  const owner = {};
  const [placed, setPlaced] = createSignal<ReadonlyMap<string, Placed<T>>>(new Map());
  /** The patch file Pierre draws: the excerpt's lines when there is an excerpt, or null when none of its lines are in the patch. */
  const file = createMemo(() => (props.file && props.excerpt ? excerptFile(props.file, props.excerpt) : props.file ?? null));
  const deleted = () => props.file?.type === "deleted";
  /** The target to scroll to once Pierre has drawn its lines, which may wait for Shiki. */
  let pending: DiffTarget | null = null;

  /**
   * Scrolls the pending target's first line into view, and with `done` forgets the target. Pierre
   * empties the file for a moment as it draws again, which drops a scroll made before, so a target
   * stays pending until Pierre's onPostRender has scrolled to it.
   */
  function scrollToPending(done: boolean) {
    const cell = pending && wrapper.querySelector("diffs-container")?.shadowRoot?.querySelector(numberCell(pending.start, untrack(deleted) || pending.old === true));
    if (!cell) return;
    if (done) pending = null;
    cell.scrollIntoView?.({ block: "center" });
  }

  /** Whether a click ends a text selection, such as the user selecting a line to comment on, rather than clicking a line or a word. */
  const selecting = () => {
    const selection = wrapper.ownerDocument.getSelection();
    return selection !== null && !selection.isCollapsed;
  };

  /** Pierre's options. setOptions replaces every option, so the callbacks go in each time. */
  const options = (layout: "split" | "unified", css: string, excerpted: boolean, clicks: { marks: boolean; folds: boolean; tokens: boolean }): FileDiffOptions<T, undefined> => ({
    theme: DIFF_THEME,
    themeType: "dark",
    diffStyle: layout,
    unsafeCSS: css,
    // Between an excerpt's hunks, the lines left out may hold changes too, so they get a plain
    // separator rather than Pierre's "10 unmodified lines".
    ...(excerpted ? { hunkSeparators: "simple" as const } : {}),
    // Pierre gives every line number a pointer while it has a click handler, so only a Diff with onMark gets one.
    ...(clicks.marks
      ? {
          onLineNumberClick: ({ lineNumber, annotationSide }: { lineNumber: number; annotationSide: "deletions" | "additions" }) => {
            if ((annotationSide === "deletions") !== untrack(deleted)) return;
            const mark = untrack(() => props.marks)?.find((item) => lineNumber >= item.start && lineNumber <= item.end);
            if (mark) untrack(() => props.onMark)?.(mark.id);
          },
        }
      : {}),
    // Pierre gives every line a pointer while it has a line click handler; sectionStyles gives the pointer back to only the folds' first lines.
    ...(clicks.folds
      ? {
          onLineClick: ({ lineNumber, annotationSide }: { lineNumber: number; annotationSide: "deletions" | "additions" }) => {
            if (annotationSide === "deletions" || selecting()) return;
            const fold = untrack(() => props.folds)?.find((item) => item.start === lineNumber);
            if (fold) untrack(() => props.onFoldClick)?.(fold.start);
          },
        }
      : {}),
    // A token click handler makes Pierre draw each token as its own element, with its column.
    ...(clicks.tokens
      ? {
          onTokenClick: (token: DiffTokenEventBaseProps) => {
            if (selecting()) return;
            untrack(() => props.onTokenClick)?.({ line: token.lineNumber, old: token.side === "deletions", start: token.lineCharStart, end: token.lineCharEnd, text: token.tokenText });
          },
        }
      : {}),
    // Pierre calls this from the effect below or, while Shiki loads, from its own callback. The
    // element starts empty; the <For> below draws the thread into it.
    renderAnnotation: (annotation) => {
      const element = document.createElement("div");
      const key = props.annotationKey?.(annotation) ?? `${annotation.side}:${annotation.lineNumber}`;
      setPlaced((map) => new Map(map).set(key, { annotation, element }));
      return element;
    },
    // Pierre removes a stale annotation's element without saying so, so after each render drop the
    // threads whose element has left the page.
    onPostRender: () => {
      setPlaced((map) => new Map([...map].filter(([, entry]) => entry.element.isConnected)));
      scrollToPending(true);
      paintHighlights();
    },
  });

  // Drive Pierre from an effect, not onSettled: with Shiki loaded, Pierre draws annotations
  // synchronously, and Solid's dev build throws if that happens inside onSettled.
  createEffect(
    () => ({
      // A patch file none of whose lines are in the excerpt draws nothing.
      source: props.file ? (file() ? { fileDiff: file()! } : null) : { oldFile: props.oldFile, newFile: props.newFile },
      layout: props.layout ?? "split",
      annotations: props.annotations ?? [],
      css: [markStyles(props.marks ?? [], props.target ?? null, deleted()), sectionStyles(file(), props.separators ?? [], props.folds ?? [], props.onFoldClick !== undefined), props.css ?? ""].filter(Boolean).join("\n"),
      excerpted: props.excerpt !== undefined,
      clicks: { marks: props.onMark !== undefined, folds: props.onFoldClick !== undefined && (props.folds?.length ?? 0) > 0, tokens: props.onTokenClick !== undefined },
    }),
    ({ source, layout, annotations, css, excerpted, clicks }) => {
      if (!source) return;
      if (instance) instance.setOptions(options(layout, css, excerpted, clicks));
      else instance = new FileDiff<T>(options(layout, css, excerpted, clicks));
      instance.render({ ...source, lineAnnotations: [...annotations], containerWrapper: wrapper, forceRender: true });
    },
  );

  /** Puts this diff's highlights on the lines Pierre drew; Pierre's onPostRender calls it again after each draw. */
  function paintHighlights() {
    const root = wrapper.querySelector("diffs-container")?.shadowRoot;
    const ranges = new Map<string, Range[]>();
    for (const highlight of (root ? untrack(() => props.highlights) : null) ?? []) {
      const row = root!.querySelector(codeRow(highlight.line, highlight.old === true));
      const range = row && rangeIn(row, highlight.start, highlight.end);
      if (range) ranges.set(highlight.name, [...(ranges.get(highlight.name) ?? []), range]);
    }
    setHighlights(owner, ranges);
  }
  createEffect(() => props.highlights, paintHighlights);

  // After the render above, which the same change runs first; a new target changes Diff's styles, so
  // Pierre draws again, and its onPostRender scrolls once more, after it draws.
  createEffect(() => props.target, (target) => {
    pending = target ?? null;
    scrollToPending(false);
  });
  onSettled(() => () => {
    instance?.cleanUp();
    setHighlights(owner, new Map());
  });

  return (
    <div class="pt-diff">
      <Show when={props.file && !file()}>
        <p class="pt-diff-empty">None of these lines are in the patch.</p>
      </Show>
      <div ref={wrapper} />
      <For each={[...placed()]} keyed={([key]) => key}>
        {(entry) => (
          <Portal mount={entry()[1].element}>
            <Errored fallback={(error) => <p class="pt-diff-thread-error">This comment could not be shown: {String(error())}</p>}>
              {untrack(() => props.renderAnnotation?.(() => entry()[1].annotation))}
            </Errored>
          </Portal>
        )}
      </For>
    </div>
  );
}
