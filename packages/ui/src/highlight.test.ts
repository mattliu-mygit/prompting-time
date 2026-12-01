import { describe, expect, it } from "vitest";
import { highlightCode } from "./index";

describe("highlightCode", () => {
  it("gives the grammar's own tokens with their scopes, for a page that reads the code's structure", async () => {
    const lines = await highlightCode("func limit(n int) int {\n\treturn n // }\n}\n", "go", { scopes: true });
    const first = lines![0]!.map((token) => [token.content, token.scopes!.at(-1)]);
    expect(first.slice(0, 3)).toEqual([
      ["func", "keyword.function.go"],
      [" ", "source.go"],
      ["limit", "entity.name.function.go"],
    ]);
    // Without scopes, Shiki joins tokens of one color, such as "(n " here.
    expect((await highlightCode("func limit(n int) int {}", "go"))![0]!.map((token) => token.content)).toContain("(n ");
    expect(lines![1]!.find((token) => token.content.includes("}"))!.scopes).toContain("comment.line.double-slash.go");
  });

  it("returns null for a language Shiki has no grammar for", async () => {
    expect(await highlightCode("x", "no-such-language", { scopes: true })).toBeNull();
  });
});
