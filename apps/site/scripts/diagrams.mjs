// @ts-check

/** @typedef {NonNullable<import('@astrojs/markdown-satteri').SatteriProcessorOptions['mdastPlugins']>[number]} MdastPluginEntry */
/** @typedef {Exclude<MdastPluginEntry, Function | readonly unknown[] | null | undefined | false>} MdastPlugin */
/** @typedef {NonNullable<MdastPlugin['containerDirective']>} DirectiveVisitor */
/** @typedef {Parameters<DirectiveVisitor>[0]} Directive */
/** @typedef {Parameters<DirectiveVisitor>[1]} Context */
/** @typedef {Directive['children'][number]} Block */

/** What a history cell can say about one target at one commit, and the style for it. */
const states = new Map([
  ["Deployed", "deployed"],
  ["Skipped", "skipped"],
  ["Failed", "failed"],
  ["Deploy", "deploy"],
  ["Skip", "skip"],
]);

/**
 * Draw diagrams from Markdown that still reads as text. A container directive wraps ordinary
 * Markdown, so the `.md` endpoints and the language-model files keep the same content as a list
 * or a table, and the page gets a captioned figure that `global.css` draws as a diagram:
 *
 * - `:::flow[Caption]` holds one ordered list of stages. Each stage starts with a bold title. A
 *   nested ordered list holds the steps inside a stage, and a blockquote holds a branch or a note.
 * - `:::history[Caption]` holds one table: commits in rows, oldest first, then one column per
 *   deploy target. Each cell starts with Deployed, Skipped, Failed, Deploy, or Skip. The last row
 *   is the current push, and each target's column is shaded from its last Deployed row to it:
 *   the commits that the target is compared across.
 *
 * Anything else stops the build, so a mistyped diagram never renders as plain text by accident.
 */
export default function diagrams() {
  /** @satisfies {MdastPlugin} */
  const plugin = {
    name: "quality-diagrams",
    containerDirective(node, context) {
      const kind = node.name;
      if (kind !== "flow" && kind !== "history")
        throw new Error(`Unknown diagram :::${kind}. Use :::flow or :::history.`);
      const [label, body, ...rest] = node.children;
      if (label?.type !== "paragraph" || !label.data?.directiveLabel)
        throw new Error(`:::${kind} needs a caption, as in :::${kind}[What it shows].`);
      if (!body || rest.length > 0)
        throw new Error(`:::${kind} holds exactly one ${kind === "flow" ? "ordered list" : "table"}.`);
      context.setProperty(node, "data", {
        hName: "figure",
        hProperties: { className: ["docs-diagram", `docs-${kind}`] },
      });
      context.setProperty(label, "data", { hName: "figcaption" });
      if (kind === "flow") flow(body, context);
      else history(body, context);
    },
  };
  return plugin;
}

/**
 * Mark each stage's title. The lists drop their markers for drawn ones, so they also keep an
 * explicit list role, which some screen readers otherwise remove with the markers.
 * @param {Block} list
 * @param {Context} context
 */
function flow(list, context) {
  if (list.type !== "list" || !list.ordered) throw new Error(":::flow holds exactly one ordered list.");
  context.setProperty(list, "data", { hProperties: { role: "list" } });
  for (const stage of list.children) {
    const [heading] = stage.children;
    const title = heading?.type === "paragraph" ? heading.children[0] : undefined;
    if (title?.type !== "strong")
      throw new Error(`Each :::flow stage starts with a bold title: ${context.textContent(stage).slice(0, 60)}`);
    context.setProperty(title, "data", { hProperties: { className: ["docs-flow-title"] } });
    for (const block of stage.children)
      if (block.type === "list" && block.ordered) context.setProperty(block, "data", { hProperties: { role: "list" } });
  }
}

/**
 * Give every target cell its state, and shade the commits each target is compared across.
 * @param {Block} table
 * @param {Context} context
 */
function history(table, context) {
  if (table.type !== "table") throw new Error(":::history holds exactly one table.");
  const [header, ...rows] = table.children;
  const current = rows.at(-1);
  if (!header || !current || rows.length < 2) throw new Error(":::history needs at least two commits.");
  context.setProperty(current, "data", { hProperties: { dataCurrent: "" } });
  for (let column = 1; column < header.children.length; column += 1) {
    const values = rows.map((row) => {
      const cell = row.children[column];
      const text = cell ? context.textContent(cell).trim() : "";
      const state = states.get(/^[A-Za-z]+/.exec(text)?.[0] ?? "");
      if (!cell || !state) throw new Error(`A :::history cell starts with ${[...states.keys()].join(", ")}: "${text}"`);
      return { cell, state };
    });
    const last = values.at(-1);
    if (last?.state !== "deploy" && last?.state !== "skip")
      throw new Error(":::history ends with the current push: Deploy or Skip for each target.");
    // A target that never deployed is compared across every commit, as on its first run.
    const base = Math.max(
      values.slice(0, -1).findLastIndex((value) => value.state === "deployed"),
      0,
    );
    values.forEach(({ cell, state }, index) => {
      context.setProperty(cell, "data", {
        hProperties:
          index < base ? { dataState: state } : { dataState: state, dataRange: range(index, base, values.length) },
      });
    });
  }
}

/**
 * Where a cell falls in its target's compared commits.
 * @param {number} index
 * @param {number} base
 * @param {number} count
 */
function range(index, base, count) {
  if (index === base) return "base";
  if (index === count - 1) return "current";
  return "between";
}
