// @ts-check

import GithubSlugger from "github-slugger";

/** @typedef {NonNullable<import('@astrojs/markdown-satteri').SatteriProcessorOptions['hastPlugins']>[number]} HastPlugin */

const anchorClass = "ui-heading-anchor";
const anchoredLevels = new Set(["h2", "h3"]);

/**
 * Give guide section headings Lumen's HeadingAnchor permalink. Markdown cannot render the Astro
 * component, so this emits its documented no-script markup: the heading and a fragment link.
 *
 * User plugins run before Astro assigns heading ids, so this assigns them with the same slugger
 * and order. Astro keeps an existing id, which leaves its heading list and the anchors in step.
 */
export default function headingAnchors() {
  /** @type {HastPlugin} */
  const factory = () => {
    const slugger = new GithubSlugger();
    return {
      name: "quality-heading-anchors",
      element: {
        filter: ["h1", "h2", "h3", "h4", "h5", "h6"],
        visit(node, context) {
          const parent = context.parent(node);
          const parentClasses = parent && "properties" in parent ? parent.properties.className : undefined;
          if (Array.isArray(parentClasses) && parentClasses.includes(anchorClass)) return;

          const label = context.textContent(node).trim();
          const existingId = node.properties.id;
          const id = typeof existingId === "string" && existingId !== "" ? existingId : slugger.slug(label);
          if (existingId !== id) context.setProperty(node, "id", id);
          if (!anchoredLevels.has(node.tagName)) return;

          const { className } = node.properties;
          const classes = Array.isArray(className) ? className : [];
          context.setProperty(node, "className", [...classes, "ui-heading-anchor__heading"]);
          context.wrapNode(node, {
            type: "element",
            tagName: "div",
            properties: {
              className: [anchorClass],
              dataLevel: node.tagName.slice(1),
              dataSlot: "heading-anchor",
              dataUiHeadingAnchor: "",
            },
            children: [
              {
                type: "element",
                tagName: "span",
                properties: { className: ["ui-heading-anchor__actions"], dataSlot: "heading-anchor-actions" },
                children: [
                  {
                    type: "element",
                    tagName: "a",
                    properties: {
                      ariaLabel: `Link to section: ${label}`,
                      className: ["ui-heading-anchor__link"],
                      dataSlot: "heading-anchor-link",
                      href: `#${id}`,
                    },
                    children: [
                      {
                        type: "element",
                        tagName: "span",
                        properties: { ariaHidden: "true", className: ["ui-heading-anchor__hash"] },
                        children: [{ type: "text", value: "#" }],
                      },
                    ],
                  },
                ],
              },
            ],
          });
        },
      },
    };
  };
  return factory;
}
