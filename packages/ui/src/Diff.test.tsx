import { fireEvent, screen, waitFor } from "@testing-library/dom";
import { createSignal, onCleanup } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import { DIFF_THEME, Diff, diffLineSelector, diffTheme, excerptFile, parsePatchFiles, type DiffLineAnnotation, type FileContents, type FileDiffMetadata } from "./index";
import { axeViolations, render } from "./test/render";

const oldFile: FileContents = { name: "score.go", contents: 'package score\n\n// Pass is the lowest passing score.\nconst Pass = 0.5\n\nfunc Name() string {\n\treturn "old"\n}\n' };
const newFile: FileContents = { name: "score.go", contents: 'package score\n\n// Pass is the lowest passing score.\nconst Pass = 0.6\n\nfunc Name() string {\n\treturn "new"\n}\n' };

interface Thread {
  id: string;
  text: string;
}
const nameThread: DiffLineAnnotation<Thread> = { side: "additions", lineNumber: 7, metadata: { id: "t1", text: "Say why the name changed." } };
const passThread: DiffLineAnnotation<Thread> = { side: "additions", lineNumber: 4, metadata: { id: "t0", text: "Why 0.6?" } };

function ThreadView(props: { annotation: () => DiffLineAnnotation<Thread>; onDispose?: (id: string) => void }) {
  onCleanup(() => props.onDispose?.(props.annotation().metadata.id));
  return (
    <label>
      <input type="checkbox" checked />
      Include {props.annotation().metadata.text}
    </label>
  );
}

const host = () => document.querySelector("diffs-container");
const slotOf = (text: string) => screen.getByRole("checkbox", { name: `Include ${text}` }).closest("[data-annotation-slot]");

describe("Diff", () => {
  it("draws each thread under its line, with code colored by Sigil's variables", async () => {
    render(() => (
      <Diff
        oldFile={oldFile}
        newFile={newFile}
        annotations={[nameThread]}
        annotationKey={(annotation) => annotation.metadata.id}
        renderAnnotation={(annotation) => <ThreadView annotation={annotation} />}
      />
    ));
    const checkbox = await screen.findByRole("checkbox", { name: "Include Say why the name changed." }, { timeout: 10_000 });
    expect(checkbox.closest("[data-annotation-slot]")).toHaveAttribute("slot", "annotation-additions-7");
    expect(checkbox.closest("diffs-container")).toBe(host());
    const styles = [...host()!.shadowRoot!.querySelectorAll("[style]")].map((element) => element.getAttribute("style"));
    expect(styles).toContain("color:var(--s-code-string-color)");
    expect(styles).toContain("color:var(--s-code-keyword-color)");
    expect(await axeViolations()).toEqual([]);
  });

  it("keeps a thread and its state when Pierre rebuilds the thread's element", async () => {
    const [annotations, setAnnotations] = createSignal([nameThread]);
    const disposed = vi.fn();
    render(() => (
      <Diff
        oldFile={oldFile}
        newFile={newFile}
        annotations={annotations()}
        annotationKey={(annotation) => annotation.metadata.id}
        renderAnnotation={(annotation) => <ThreadView annotation={annotation} onDispose={disposed} />}
      />
    ));
    const checkbox = await screen.findByRole("checkbox", { name: "Include Say why the name changed." }, { timeout: 10_000 });
    fireEvent.click(checkbox);
    const firstSlot = slotOf("Say why the name changed.");

    // A thread inserted above changes the first thread's index, so Pierre rebuilds its element.
    setAnnotations([passThread, nameThread]);
    await screen.findByRole("checkbox", { name: "Include Why 0.6?" });
    await waitFor(() => expect(firstSlot).not.toBeInTheDocument());
    expect(screen.getByRole("checkbox", { name: "Include Say why the name changed." })).toBe(checkbox);
    expect(checkbox).not.toBeChecked();
    expect(slotOf("Say why the name changed.")).toHaveAttribute("slot", "annotation-additions-7");
    expect(disposed).not.toHaveBeenCalled();

    setAnnotations([passThread]);
    await waitFor(() => expect(disposed).toHaveBeenCalledExactlyOnceWith("t1"));
    expect(screen.queryByRole("checkbox", { name: "Include Say why the name changed." })).not.toBeInTheDocument();
  });

  it("shows an error in place of a thread that throws and keeps the other threads", async () => {
    render(() => (
      <Diff
        oldFile={oldFile}
        newFile={newFile}
        annotations={[passThread, nameThread]}
        annotationKey={(annotation) => annotation.metadata.id}
        renderAnnotation={(annotation) => {
          if (annotation().metadata.id === "t0") throw new Error("bad draft");
          return <ThreadView annotation={annotation} />;
        }}
      />
    ));
    expect(await screen.findByText("This comment could not be shown: Error: bad draft", undefined, { timeout: 10_000 })).toBeInTheDocument();
    expect(screen.getByRole("checkbox", { name: "Include Say why the name changed." })).toBeChecked();
  });

  it("draws one file of a parsed patch, with threads under its lines", async () => {
    const patch = [
      "diff --git a/score.go b/score.go",
      "--- a/score.go",
      "+++ b/score.go",
      "@@ -3,6 +3,6 @@ package score",
      " // Pass is the lowest passing score.",
      "-const Pass = 0.5",
      "+const Pass = 0.6",
      " ",
      " func Name() string {",
      '-\treturn "old"',
      '+\treturn "new"',
      " }",
      "",
    ].join("\n");
    const [file] = parsePatchFiles(patch).flatMap((parsed) => parsed.files);
    render(() => (
      <Diff
        file={file!}
        layout="unified"
        annotations={[passThread]}
        annotationKey={(annotation) => annotation.metadata.id}
        renderAnnotation={(annotation) => <ThreadView annotation={annotation} />}
      />
    ));
    const checkbox = await screen.findByRole("checkbox", { name: "Include Why 0.6?" }, { timeout: 10_000 });
    expect(checkbox.closest("[data-annotation-slot]")).toHaveAttribute("slot", "annotation-additions-4");
    const styles = [...host()!.shadowRoot!.querySelectorAll("[style]")].map((element) => element.getAttribute("style"));
    expect(styles).toContain("color:var(--s-code-string-color)");
    expect(diffTheme.name).toBe(DIFF_THEME);
  });
});

/** An invented 30-line Go file's patch: line 4 changed near the top, and lines 24 and 25 near the end. */
const longPatch = [
  "diff --git a/limits.go b/limits.go",
  "--- a/limits.go",
  "+++ b/limits.go",
  "@@ -1,30 +1,31 @@",
  " package limits",
  " ",
  " // Max is the most one request may send.",
  "-const Max = 10",
  "+const Max = 20",
  ...Array.from({ length: 18 }, (_, index) => ` // filler ${index + 5}`),
  " func Check(n int) error {",
  " \tif n > Max {",
  "-\t\treturn errTooMany",
  "+\t\treturn fmt.Errorf(\"%d is over %d\", n, Max)",
  "+\t\t// The caller shows this.",
  " \t}",
  " \treturn nil",
  " }",
  " ",
  " // end",
  "",
].join("\n");
const longFile = () => parsePatchFiles(longPatch).flatMap((parsed) => parsed.files)[0]!;
const numbers = (file: FileDiffMetadata) => file.hunks.map((hunk) => [hunk.additionStart, hunk.additionCount]);

describe("excerptFile", () => {
  it("keeps the lines in each range with three lines around them, at their real line numbers", () => {
    const excerpt = excerptFile(longFile(), [{ start: 25, end: 25 }])!;
    // New lines 22 to 28: three before line 25, the change (one line out, two in), and three after.
    expect(numbers(excerpt)).toEqual([[22, 7]]);
    expect(excerpt.additionLines.join("")).toContain("is over");
    expect(excerpt.deletionLines.join("")).toContain("errTooMany");
  });

  it("makes one hunk per range far apart, and none for a range outside the patch", () => {
    expect(numbers(excerptFile(longFile(), [{ start: 4, end: 4 }, { start: 25, end: 26 }])!)).toEqual([[1, 7], [22, 8]]);
    expect(excerptFile(longFile(), [{ start: 200, end: 210 }])).toBeNull();
  });
});

describe("Diff's excerpts, marks, and target", () => {
  it("draws only the excerpt, marks its lines' numbers, and calls onMark for a click on one", async () => {
    const onMark = vi.fn();
    render(() => <Diff file={longFile()} layout="unified" excerpt={[{ start: 24, end: 26 }]} marks={[{ id: "place-1", label: "1", start: 25, end: 26 }]} onMark={onMark} />);
    const root = () => host()?.shadowRoot;
    await waitFor(() => expect(root()?.querySelector('[data-column-number="25"]')).not.toBeNull(), { timeout: 10_000 });
    expect(root()!.querySelector('[data-column-number="5"]')).toBeNull();
    const css = [...root()!.querySelectorAll("style")].map((style) => style.textContent).join("\n");
    expect(css).toContain('[data-column-number="25"]');
    expect(css).toContain('content:"1"');
    // Pierre gives the line numbers a pointer while it has a click handler.
    expect(root()!.querySelector("pre")).toHaveAttribute("data-interactive-line-numbers");
    const cell = root()!.querySelector<HTMLElement>('[data-column-number="26"]:not([data-line-type="change-deletion"])')!;
    fireEvent.pointerDown(cell, { button: 0 });
    fireEvent.pointerUp(cell, { button: 0 });
    fireEvent.click(cell);
    expect(onMark).toHaveBeenCalledWith("place-1");
  });

  it("draws marks without onMark plain, with no pointer on the line numbers, since a click on them does nothing", async () => {
    render(() => <Diff file={longFile()} layout="unified" excerpt={[{ start: 24, end: 26 }]} marks={[{ id: "line-25", label: "", start: 25, end: 26 }]} />);
    await waitFor(() => expect(host()?.shadowRoot?.querySelector('[data-column-number="25"]')).not.toBeNull(), { timeout: 10_000 });
    const css = [...host()!.shadowRoot!.querySelectorAll("style")].map((style) => style.textContent).join("\n");
    expect(css).toContain("color:var(--s-warning)");
    // The diff is light or dark as the page is, not as Pierre's themeType says.
    expect(css).toContain(":host{color-scheme:inherit}");
    expect(host()!.shadowRoot!.querySelector("pre")).not.toHaveAttribute("data-interactive-line-numbers");
  });

  it("scrolls the target's first line into view, again for a new target object, once Pierre has drawn the lines again", async () => {
    const scrolled = vi.fn();
    const elements: Element[] = [];
    Element.prototype.scrollIntoView = function (this: Element) {
      elements.push(this);
      scrolled(this.getAttribute("data-column-number"));
    };
    const [target, setTarget] = createSignal({ start: 25, end: 26 });
    render(() => <Diff file={longFile()} layout="unified" target={target()} />);
    await waitFor(() => expect(scrolled).toHaveBeenCalledWith("25"), { timeout: 10_000 });
    setTarget({ start: 4, end: 4 });
    await waitFor(() => expect(scrolled).toHaveBeenLastCalledWith("4"));
    // A new target changes the diff's styles, so Pierre draws its lines again, emptying the file for
    // a moment, which drops a scroll to the line it drew before.
    await waitFor(() => expect(elements.at(-1)?.isConnected).toBe(true));
    // @ts-expect-error jsdom has no scrollIntoView; the test put one in for itself.
    delete Element.prototype.scrollIntoView;
  });

  it("highlights and scrolls to a removed line of a file the change keeps, for a target that counts old lines", async () => {
    const scrolled = vi.fn();
    Element.prototype.scrollIntoView = function (this: Element) {
      scrolled(this.getAttribute("data-column-number"), this.getAttribute("data-line-type"));
    };
    // Old line 25 is the removed `return errTooMany`; new line 25 is the line that replaced it.
    render(() => <Diff file={longFile()} layout="unified" target={{ start: 25, end: 25, old: true }} />);
    await waitFor(() => expect(scrolled).toHaveBeenCalledWith("25", "change-deletion"), { timeout: 10_000 });
    const root = host()!.shadowRoot!;
    const css = [...root.querySelectorAll("style")].map((style) => style.textContent).join("\n");
    expect(css).toContain('[data-line="25"][data-line-type="change-deletion"]');
    expect(root.querySelector('[data-line="25"][data-line-type="change-deletion"]')).toHaveTextContent("errTooMany");
    // @ts-expect-error jsdom has no scrollIntoView; the test put one in for itself.
    delete Element.prototype.scrollIntoView;
  });
});

/** An invented Go file's patch: an import block, unchanged, above a changed call of a helper defined below it. */
const helperPatch = [
  "diff --git a/limits.go b/limits.go",
  "--- a/limits.go",
  "+++ b/limits.go",
  "@@ -1,12 +1,12 @@",
  " package limits",
  " ",
  " import (",
  ' \t"errors"',
  ' \t"fmt"',
  " )",
  " ",
  "-var errTooMany = errors.New(\"too many\")",
  "+var errTooMany = fmt.Errorf(\"over %d\", limit(1))",
  " ",
  " func limit(n int) int { return n * 10 }",
  " ",
  " // end",
  "",
].join("\n");
const helperFile = () => parsePatchFiles(helperPatch).flatMap((parsed) => parsed.files)[0]!;
const shadow = () => host()?.shadowRoot ?? null;
const cssOf = (root: ShadowRoot) => [...root.querySelectorAll("style")].map((style) => style.textContent).join("\n");

describe("Diff's css, folds, highlights, and token clicks", () => {
  it("adds the page's css after its own and selects lines with diffLineSelector", async () => {
    const css = `${diffLineSelector(8)}{outline:1px solid red}\n${diffLineSelector(8, { old: true, part: "number" })}{color:red}`;
    render(() => <Diff file={helperFile()} layout="split" css={css} />);
    await waitFor(() => expect(shadow()?.querySelector('[data-line="8"]')).not.toBeNull(), { timeout: 10_000 });
    const root = shadow()!;
    expect(cssOf(root)).toContain(css);
    // The new line in the right column, and the removed line's number in the left.
    expect([...root.querySelectorAll(diffLineSelector(8))].map((row) => row.textContent)).toEqual(['var errTooMany = fmt.Errorf("over %d", limit(1))']);
    expect([...root.querySelectorAll(diffLineSelector(8, { old: true, part: "number" }))].map((cell) => cell.textContent)).toEqual(["8"]);
  });

  it("draws a separator above a line in both columns", async () => {
    render(() => <Diff file={helperFile()} layout="split" separators={[10]} />);
    await waitFor(() => expect(shadow()?.querySelector('[data-line="10"]')).not.toBeNull(), { timeout: 10_000 });
    // Line 10 is row 10 in one column (after the removed line 8 and its replacement) and row 9 side by side.
    expect(cssOf(shadow()!)).toContain('[data-line-index="10,9"]{border-top:1px solid var(--s-border-muted)}');
    expect([...shadow()!.querySelectorAll('[data-line-index="10,9"]')].map((cell) => cell.textContent)).toEqual(["10", "func limit(n int) int { return n * 10 }", "10", "func limit(n int) int { return n * 10 }"]);
  });

  it("hides a fold's lines in both columns, labels its first line, and calls onFoldClick for a click on it", async () => {
    const onFoldClick = vi.fn();
    const [open, setOpen] = createSignal(false);
    render(() => <Diff file={helperFile()} layout="split" folds={[{ start: 3, end: 6, label: open() ? "▾ Fold" : "▸ 3 more lines · Imports", open: open() }]} onFoldClick={onFoldClick} />);
    await waitFor(() => expect(shadow()?.querySelector('[data-line="3"]')).not.toBeNull(), { timeout: 10_000 });
    const root = shadow()!;
    // Lines 4 to 6 are rows 3 to 5 of both columns; Pierre's cells of a row share its data-line-index.
    expect(cssOf(root)).toContain('[data-line-index="3,3"],[data-line-index="4,4"],[data-line-index="5,5"]{display:none}');
    expect(root.querySelectorAll('[data-line-index="3,3"]')).toHaveLength(4);
    expect(root.querySelector('[data-line-index="3,3"][data-line="4"]')).toHaveTextContent('"errors"');
    expect(cssOf(root)).toContain(`${diffLineSelector(3)}::after{content:"  ▸ 3 more lines · Imports"`);
    expect(root.querySelector("pre")).toHaveAttribute("data-interactive-lines");

    const first = root.querySelector<HTMLElement>(`[data-additions] [data-line="3"]`)!;
    fireEvent.pointerDown(first, { button: 0 });
    fireEvent.pointerUp(first, { button: 0 });
    fireEvent.click(first);
    expect(onFoldClick).toHaveBeenCalledExactlyOnceWith(3);

    // A click that ends a text selection, as when the user selects the line to comment on it, is not a fold click.
    const selection = document.getSelection()!;
    selection.selectAllChildren(document.body);
    fireEvent.click(root.querySelector<HTMLElement>(`[data-additions] [data-line="3"]`)!);
    expect(onFoldClick).toHaveBeenCalledOnce();
    selection.removeAllRanges();

    setOpen(true);
    await waitFor(() => expect(cssOf(shadow()!)).toContain('content:"  ▾ Fold"'));
    expect(cssOf(shadow()!)).not.toContain("display:none");
  });

  it("highlights columns of lines in the page's shared highlights, and calls onTokenClick for a click on a word", async () => {
    const highlights = new Map<string, Range[]>();
    vi.stubGlobal("Highlight", class {
      ranges: Range[];
      constructor(...ranges: Range[]) {
        this.ranges = ranges;
      }
    });
    const registry = { set: (name: string, value: { ranges: Range[] }) => highlights.set(name, value.ranges), delete: (name: string) => highlights.delete(name) };
    Object.defineProperty(CSS, "highlights", { value: registry, configurable: true });
    const onTokenClick = vi.fn();
    const [lines, setLines] = createSignal([
      { name: "limit", line: 8, start: 39, end: 44 },
      { name: "limit", line: 10, start: 5, end: 10 },
    ]);
    render(() => <Diff file={helperFile()} layout="unified" highlights={lines()} onTokenClick={onTokenClick} />);
    await waitFor(() => expect(highlights.get("limit")?.map(String)).toEqual(["limit", "limit"]), { timeout: 10_000 });
    expect(highlights.get("limit")!.map((range) => range.startContainer.parentElement!.closest("[data-line]")!.getAttribute("data-line"))).toEqual(["8", "10"]);

    const word = [...shadow()!.querySelectorAll<HTMLElement>('[data-line="10"] [data-char]')].find((token) => token.textContent === "limit")!;
    fireEvent.pointerDown(word, { button: 0 });
    fireEvent.pointerUp(word, { button: 0 });
    fireEvent.click(word);
    expect(onTokenClick).toHaveBeenCalledExactlyOnceWith({ line: 10, old: false, start: 5, end: 10, text: "limit" });

    setLines([]);
    await waitFor(() => expect(highlights.has("limit")).toBe(false));
    vi.unstubAllGlobals();
    // @ts-expect-error jsdom has no CSS.highlights; the test put one in for itself.
    delete CSS.highlights;
  });
});
