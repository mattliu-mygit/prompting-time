import { getSharedHighlighter } from "@pierre/diffs";
import { DIFF_THEME, registerDiffTheme } from "./diffTheme";

/**
 * One colored piece of a highlighted line. `color` is a Sigil variable, such as var(--s-code-string-color).
 * With `scopes`, each piece is one token of the grammar, with its TextMate scope names from the
 * outermost, such as ["source.ts", "meta.function.ts", "entity.name.function.ts"].
 */
export interface CodeToken {
  content: string;
  color?: string;
  scopes?: string[];
}

/** A Shiki token with includeExplanation: the grammar's tokens it joins, each with its scopes. */
type ExplainedToken = { content: string; color?: string; explanation?: { content: string; scopes: { scopeName: string }[] }[] };

/**
 * Highlights code with the Shiki highlighter Diff already uses and the same Sigil theme, so the app
 * has one highlighter. Returns the lines' tokens, or null when Shiki has no grammar for the
 * language. Shiki loads each grammar the first time it is needed. With `scopes`, the tokens are the
 * grammar's own, which Shiki otherwise joins while they share a color, each with its scopes, for a
 * page that reads the code's structure, such as where its functions start.
 */
export async function highlightCode(code: string, language: string, options: { scopes?: boolean } = {}): Promise<CodeToken[][] | null> {
  registerDiffTheme();
  try {
    const highlighter = await getSharedHighlighter({ themes: [DIFF_THEME], langs: [language] });
    if (!options.scopes) {
      return highlighter.codeToTokens(code, { lang: language, theme: DIFF_THEME }).tokens.map((line) => line.map(({ content, color }) => ({ content, color })));
    }
    // Pierre's types leave out Shiki's includeExplanation, which its Shiki highlighter passes on;
    // highlight.test checks that the scopes come back.
    const { tokens } = highlighter.codeToTokens(code, { lang: language, theme: DIFF_THEME, includeExplanation: "scopeName" } as Parameters<typeof highlighter.codeToTokens>[1]);
    return (tokens as ExplainedToken[][]).map((line) =>
      line.flatMap(({ content, color, explanation }) =>
        explanation ? explanation.map((part) => ({ content: part.content, color, scopes: part.scopes.map((scope) => scope.scopeName) })) : [{ content, color, scopes: [] }],
      ),
    );
  } catch {
    return null;
  }
}
