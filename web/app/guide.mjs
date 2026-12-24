// Makes the help page from docs/GUIDE.md at the build. It knows the Markdown
// that the guide uses, and stops the build at anything else that would show
// as signs instead of a page.

import { readFileSync } from "node:fs";

const escape = (t) => t.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");
export const slug = (t) => t.toLowerCase().replace(/[^a-z0-9 ]/g, "").replace(/ +/g, "-");

function inline(text) {
  return text.split(/(`[^`]+`)/).map((part, i) => {
    if (i % 2) return `<code>${escape(part.slice(1, -1))}</code>`;
    const out = escape(part)
      .replace(/\*\*([^*]+)\*\*/g, "<b>$1</b>")
      .replace(/\[([^\]]+)\]\((https:\/\/[^)\s]+|#[a-z0-9-]+)\)/g, '<a href="$2">$1</a>');
    if (/\*|\]\(|`/.test(out)) throw new Error(`the guide has Markdown that the help page cannot show: ${text}`);
    return out;
  }).join("");
}

const ITEM = /^(\d+\.|-) +/;

/** The blocks of some lines. The lines of an item lose its indentation and
 *  are blocks again. */
function blocks(lines) {
  let out = "";
  for (let i = 0; i < lines.length; ) {
    const line = lines[i];
    const heading = /^(#{1,3}) (.+)$/.exec(line);
    if (!line.trim()) i++;
    else if (heading) {
      const n = heading[1].length;
      out += `<h${n} id="${slug(heading[2])}">${inline(heading[2])}</h${n}>\n`;
      i++;
    } else if (line.startsWith("```")) {
      const end = lines.indexOf("```", i + 1);
      if (end < 0) throw new Error("a command in the guide has no end");
      out += `<pre tabindex="0"><code>${escape(lines.slice(i + 1, end).join("\n"))}</code></pre>\n`;
      i = end + 1;
    } else if (line.startsWith("|")) {
      const rows = [];
      for (; lines[i]?.startsWith("|"); i++) rows.push(lines[i].slice(1, -1).split("|").map((c) => inline(c.trim())));
      const cells = (row, tag) => `<tr>${row.map((c) => `<${tag}>${c}</${tag}>`).join("")}</tr>`;
      out += `<table><thead>${cells(rows[0], "th")}</thead><tbody>${rows.slice(2).map((r) => cells(r, "td")).join("")}</tbody></table>\n`;
    } else if (ITEM.test(line)) {
      const tag = /^\d/.test(line) ? "ol" : "ul";
      out += `<${tag}>\n`;
      while (i < lines.length && ITEM.test(lines[i])) {
        const width = ITEM.exec(lines[i])[0].length;
        const item = [lines[i].slice(width)];
        for (i++; i < lines.length && (!lines[i].trim() || lines[i].startsWith(" ".repeat(width))); i++) item.push(lines[i].slice(width));
        out += `<li>${blocks(item)}</li>\n`;
      }
      out += `</${tag}>\n`;
    } else {
      const text = [];
      for (; i < lines.length && lines[i].trim() && !/^(#|```|\|)/.test(lines[i]) && !(text.length && ITEM.test(lines[i])); i++) text.push(lines[i].trim());
      out += `<p>${inline(text.join(" "))}</p>\n`;
    }
  }
  return out;
}

/** The page: the title, what comes before the first part, the list of the
 *  parts, and the parts. */
export function page(markdown) {
  const at = markdown.indexOf("\n## ");
  const parts = [...markdown.matchAll(/^## (.+)$/gm)].map((m) => `<li><a href="#${slug(m[1])}">${inline(m[1])}</a></li>`);
  return `${blocks(markdown.slice(0, at).split("\n"))}<nav aria-label="Parts of this guide"><ul>${parts.join("")}</ul></nav>\n${blocks(markdown.slice(at).split("\n"))}`;
}

/** Puts the guide into help.html. */
export function guide() {
  const file = new URL("../../docs/GUIDE.md", import.meta.url).pathname;
  return {
    name: "guide",
    transformIndexHtml: (html) => html.replace("<!-- guide -->", () => page(readFileSync(file, "utf8"))),
  };
}
