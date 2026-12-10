#!/usr/bin/env node
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..", "..");

const DIRECTIVES = [
  /^@ts-(expect-error|ignore|nocheck|check)\b/,
  /^eslint-(disable|enable)(-next-line|-line)?\b/,
  /^prettier-ignore\b/,
  /^@vite-ignore\b/,
  /^@vitest-environment\b/,
  /^<reference\b/,
  /^[@#]__PURE__\b/,
  /^@jsx(ImportSource|Runtime|Frag|RuntimePragma|FragPragma)\b/,
];

const OP_WORDS = new Set([
  "return",
  "typeof",
  "instanceof",
  "in",
  "of",
  "new",
  "delete",
  "void",
  "throw",
  "case",
  "do",
  "else",
  "yield",
  "await",
]);

const ID_START = /[A-Za-z_$\u0080-\uffff]/;
const ID_PART = /[\w$\u0080-\uffff]/;
const SPACE = /\s/;

function normalize(text) {
  let body = text;
  if (body.startsWith("///")) body = body.slice(3);
  else if (body.startsWith("//")) body = body.slice(2);
  else if (body.startsWith("/*")) body = body.endsWith("*/") ? body.slice(2, -2) : body.slice(2);
  return body.replace(/^\*+/, "").trim();
}

function isDirective(text) {
  const body = normalize(text);
  return DIRECTIVES.some((re) => re.test(body));
}

function lex(src, tsx) {
  const n = src.length;
  const comments = [];
  const wrappers = [];

  function skipString(start) {
    const quote = src[start];
    let i = start + 1;
    while (i < n) {
      const c = src[i];
      if (c === "\\") i += 2;
      else if (c === quote) return i + 1;
      else if (c === "\n") return i;
      else i += 1;
    }
    return n;
  }

  function skipRegex(start) {
    let i = start + 1;
    let inClass = false;
    while (i < n) {
      const c = src[i];
      if (c === "\\") {
        i += 2;
        continue;
      }
      if (c === "\n") break;
      if (c === "[") inClass = true;
      else if (c === "]") inClass = false;
      else if (c === "/" && !inClass) {
        i += 1;
        break;
      }
      i += 1;
    }
    while (i < n && /[a-z]/i.test(src[i])) i += 1;
    return i;
  }

  function skipTemplate(start) {
    let i = start + 1;
    while (i < n) {
      const c = src[i];
      if (c === "\\") {
        i += 2;
        continue;
      }
      if (c === "`") return i + 1;
      if (c === "$" && src[i + 1] === "{") {
        const r = expr(i + 2, true);
        i = r.pos + 1;
        continue;
      }
      i += 1;
    }
    return n;
  }

  function skipNumber(start) {
    let i = start;
    while (i < n && /[0-9a-fA-FxXoObB._]/.test(src[i])) i += 1;
    if (i < n && /[eE]/.test(src[i])) {
      i += 1;
      if (i < n && /[+-]/.test(src[i])) i += 1;
      while (i < n && /[0-9_]/.test(src[i])) i += 1;
    }
    if (i < n && src[i] === "n") i += 1;
    return i;
  }

  function genericArrow(start) {
    let j = start + 1;
    while (j < n && /\s/.test(src[j])) j += 1;
    if (!ID_START.test(src[j] || "")) return false;
    while (j < n && ID_PART.test(src[j])) j += 1;
    while (j < n && /\s/.test(src[j])) j += 1;
    if (src[j] === ",") return true;
    return src.startsWith("extends", j) && !ID_PART.test(src[j + 7] || "");
  }

  function expr(start, stopBrace) {
    let i = start;
    let prev = "op";
    let depth = 0;
    let saw = false;
    while (i < n) {
      const c = src[i];
      if (SPACE.test(c)) {
        i += 1;
        continue;
      }
      if (c === "/") {
        if (src[i + 1] === "/") {
          const s = i;
          const nl = src.indexOf("\n", i);
          i = nl < 0 ? n : nl;
          comments.push({ start: s, end: i });
          continue;
        }
        if (src[i + 1] === "*") {
          const s = i;
          const close = src.indexOf("*/", i + 2);
          i = close < 0 ? n : close + 2;
          comments.push({ start: s, end: i });
          continue;
        }
        if (prev === "op" && src[i + 1] !== "=") {
          i = skipRegex(i);
          prev = "value";
          saw = true;
          continue;
        }
      }
      if (c === '"' || c === "'") {
        i = skipString(i);
        prev = "value";
        saw = true;
        continue;
      }
      if (c === "`") {
        i = skipTemplate(i);
        prev = "value";
        saw = true;
        continue;
      }
      if (c === "{") {
        depth += 1;
        i += 1;
        prev = "op";
        saw = true;
        continue;
      }
      if (c === "}") {
        if (depth === 0 && stopBrace) return { pos: i, sawCode: saw };
        depth -= 1;
        i += 1;
        prev = "value";
        saw = true;
        continue;
      }
      if (
        c === "<" &&
        tsx &&
        prev === "op" &&
        /[A-Za-z_$>]/.test(src[i + 1] || "") &&
        !genericArrow(i)
      ) {
        const r = jsx(i);
        i = r.pos;
        prev = "value";
        saw = true;
        continue;
      }
      if (ID_START.test(c)) {
        let j = i + 1;
        while (j < n && ID_PART.test(src[j])) j += 1;
        prev = OP_WORDS.has(src.slice(i, j)) ? "op" : "value";
        i = j;
        saw = true;
        continue;
      }
      if (/[0-9]/.test(c) || (c === "." && /[0-9]/.test(src[i + 1] || ""))) {
        i = skipNumber(i);
        prev = "value";
        saw = true;
        continue;
      }
      if (c === ")" || c === "]") {
        i += 1;
        prev = "value";
        saw = true;
        continue;
      }
      if ((c === "+" || c === "-") && src[i + 1] === c) {
        i += 2;
        prev = "value";
        saw = true;
        continue;
      }
      i += 1;
      prev = "op";
      saw = true;
    }
    return { pos: n, sawCode: saw };
  }

  function children(start) {
    let i = start;
    while (i < n) {
      const c = src[i];
      if (c === "{") {
        const braceStart = i;
        const r = expr(i + 1, true);
        if (!r.sawCode) wrappers.push({ start: braceStart, end: r.pos + 1 });
        i = r.pos + 1;
        continue;
      }
      if (c === "<") {
        const r = jsx(i);
        i = r.pos;
        if (r.closed) return i;
        continue;
      }
      i += 1;
    }
    return i;
  }

  function jsx(start) {
    let i = start + 1;
    if (src[i] === "/") {
      while (i < n && src[i] !== ">") i += 1;
      return { pos: i + 1, closed: true };
    }
    if (src[i] === ">") return { pos: children(i + 1), closed: false };
    while (i < n && !/[\s/>]/.test(src[i])) i += 1;
    while (i < n) {
      const c = src[i];
      if (c === "/" && src[i + 1] === ">") return { pos: i + 2, closed: false };
      if (c === "/" && src[i + 1] === "/") {
        const s = i;
        const nl = src.indexOf("\n", i);
        i = nl < 0 ? n : nl;
        comments.push({ start: s, end: i });
        continue;
      }
      if (c === "/" && src[i + 1] === "*") {
        const s = i;
        const close = src.indexOf("*/", i + 2);
        i = close < 0 ? n : close + 2;
        comments.push({ start: s, end: i });
        continue;
      }
      if (c === "{") {
        i = expr(i + 1, true).pos + 1;
        continue;
      }
      if (c === '"' || c === "'") {
        i = skipString(i);
        continue;
      }
      if (c === ">") {
        i += 1;
        break;
      }
      i += 1;
    }
    return { pos: children(i), closed: false };
  }

  expr(0, false);
  comments.sort((a, b) => a.start - b.start);
  return { comments, wrappers };
}

function lineIndex(src) {
  const starts = [0];
  for (let i = 0; i < src.length; i += 1) if (src[i] === "\n") starts.push(i + 1);
  return starts;
}

function lineOf(starts, pos) {
  let lo = 0;
  let hi = starts.length - 1;
  while (lo < hi) {
    const mid = (lo + hi + 1) >> 1;
    if (starts[mid] <= pos) lo = mid;
    else hi = mid - 1;
  }
  return lo + 1;
}

function checkText(src, tsx) {
  const { comments } = lex(src, tsx);
  const starts = lineIndex(src);
  const hits = [];
  for (const { start, end } of comments) {
    const text = src.slice(start, end);
    if (isDirective(text)) continue;
    hits.push({
      line: lineOf(starts, start),
      col: start - starts[lineOf(starts, start) - 1] + 1,
      text: text.split("\n")[0],
    });
  }
  return hits;
}

function collapse(lines) {
  const out = [];
  let run = 0;
  for (const line of lines) {
    if (line.trim() === "") {
      run += 1;
      continue;
    }
    if (run) out.push(...Array(run >= 3 ? 1 : run).fill(""));
    run = 0;
    out.push(line);
  }
  if (run) out.push(...Array(run >= 3 ? 1 : run).fill(""));
  return out;
}

function fixText(src, tsx) {
  const { comments, wrappers } = lex(src, tsx);
  const keep = comments.filter(({ start, end }) => !isDirective(src.slice(start, end)));
  const removals = [
    ...keep.map((r) => ({ ...r, barrier: true })),
    ...wrappers.map((r) => ({ ...r, barrier: false })),
  ].sort((a, b) => a.start - b.start);
  const merged = [];
  for (const r of removals) {
    const last = merged[merged.length - 1];
    if (last && r.start < last.end) {
      last.end = Math.max(last.end, r.end);
      last.barrier = last.barrier && r.barrier;
    } else {
      merged.push({ ...r });
    }
  }
  const starts = lineIndex(src);
  const ends = starts.slice(1).map((s) => s - 1);
  ends.push(src.length);
  const lines = [];
  for (let li = 0; li < starts.length; li += 1) {
    const lineStart = starts[li];
    const lineEnd = ends[li];
    const line = src.slice(lineStart, lineEnd);
    const pieces = [];
    let cursor = 0;
    let touched = false;
    for (const { start, end, barrier } of merged) {
      if (end <= lineStart || start >= lineEnd) continue;
      touched = true;
      const cs = Math.max(start, lineStart) - lineStart;
      const ce = Math.min(end, lineEnd) - lineStart;
      if (cs > cursor) pieces.push(line.slice(cursor, cs));
      if (barrier && line[cs - 1] !== undefined && line[ce] !== undefined) {
        if (!SPACE.test(line[cs - 1]) && !SPACE.test(line[ce])) pieces.push(" ");
      }
      cursor = Math.max(cursor, ce);
    }
    if (cursor < line.length) pieces.push(line.slice(cursor));
    const text = pieces.join("").replace(/[ \t]+$/, "");
    if (touched && text.trim() === "") continue;
    lines.push(text);
  }
  const text = collapse(lines).join("\n").replace(/^\n+|\n+$/g, "");
  return text ? `${text}\n` : "";
}

const SKIP_DIRS = new Set([".git", "target", "node_modules", "dist"]);

function walk(dir) {
  const out = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      if (!SKIP_DIRS.has(entry.name)) out.push(...walk(full));
    } else if (/\.tsx?$/.test(entry.name)) out.push(full);
  }
  return out;
}

function existing(files) {
  return files.filter((file) => fs.existsSync(file));
}

function targets(paths) {
  if (!paths.length) {
    const listed = execFileSync(
      "git",
      ["ls-files", "-co", "--exclude-standard", "--", "ui/src", "ui/tests"],
      { cwd: ROOT, encoding: "utf8" },
    );
    return existing(
      listed
        .split("\n")
        .filter((p) => /\.tsx?$/.test(p))
        .map((p) => path.join(ROOT, p)),
    );
  }
  const files = [];
  for (const p of paths) {
    const full = path.resolve(p);
    if (!fs.existsSync(full)) {
      console.error(`no-comments: ${p} does not exist`);
      return null;
    }
    if (fs.statSync(full).isDirectory()) files.push(...walk(full));
    else files.push(full);
  }
  return files.sort();
}

function main(argv) {
  const mode = argv.find((a) => a.startsWith("--"));
  const paths = argv.filter((a) => !a.startsWith("--"));
  if (mode === "--self-test") return selfTest();
  if (mode !== "--check" && mode !== "--fix") {
    console.error("usage: no-comments.mjs --check|--fix|--self-test [paths...]");
    return 2;
  }
  const listed = targets(paths);
  if (listed === null) return 2;
  let failed = 0;
  for (const file of listed) {
    const src = fs.readFileSync(file, "utf8");
    const tsx = file.endsWith(".tsx");
    const rel = path.relative(ROOT, file);
    if (mode === "--check") {
      for (const hit of checkText(src, tsx)) {
        console.log(`${rel}:${hit.line}:${hit.col}: ${hit.text.trim()}`);
        failed = 1;
      }
    } else {
      const fixed = fixText(src, tsx);
      if (fixed !== src) {
        fs.writeFileSync(file, fixed);
        console.log(`fixed ${rel}`);
      }
    }
  }
  return failed;
}

function selfTest() {
  const count = (src, tsx = true) =>
    lex(src, tsx).comments.filter(({ start, end }) => !isDirective(src.slice(start, end))).length;
  const strip = (src, tsx = true) => fixText(src, tsx);

  if (count('const u = "http://x//y";') !== 0) throw new Error("string url");
  if (count("const r = /\\/\\//g; // real") !== 1) throw new Error("regex literal");
  if (count("const t = `a // b ${x /* real */}`;") !== 1) throw new Error("template");
  if (count("const a = <p>don't // touch /* this */</p>;") !== 0) throw new Error("jsx text");
  if (count("const a = <p>{/* real */}</p>;") !== 1) throw new Error("jsx comment");
  if (count("const a = <><b /></>;") !== 0) throw new Error("jsx fragment");
  if (count("const a = <b // attr\n  x={1} />;") !== 1) throw new Error("jsx attr comment");
  if (count("const a = b < c ? 1 : 2;") !== 0) throw new Error("comparison");
  if (count("const d = a / b; const e = 1 / 2;") !== 0) throw new Error("division");
  if (count("// @ts-expect-error\nf();") !== 0) throw new Error("ts directive");
  if (count('/// <reference types="vite/client" />') !== 0) throw new Error("reference");
  if (count("/* eslint-disable */\nx();") !== 0) throw new Error("eslint directive");
  if (count("const x = 1; // c\n/* b */\n") !== 2) throw new Error("basic");
  if (count("type T = A | B; // keep out") !== 1) throw new Error("ts type");
  if (count("const g = <T,>(x: T) => x; // c") !== 1) throw new Error("generic arrow");

  const scratch = fs.mkdtempSync(path.join(os.tmpdir(), "nc-"));
  const gone = path.join(scratch, "gone.ts");
  fs.writeFileSync(gone, "// x\n");
  fs.unlinkSync(gone);
  if (existing([gone, gone.replace("gone.ts", "stays.ts")]).length !== 0)
    throw new Error("deleted file kept");
  fs.writeFileSync(gone, "// x\n");
  if (existing([gone]).length !== 1) throw new Error("existing file dropped");
  fs.rmSync(scratch, { recursive: true, force: true });

  if (strip("const a = 1; // gone\n") !== "const a = 1;\n") throw new Error("trailing");
  if (strip("// lead\nconst a = 1;\n") !== "const a = 1;\n") throw new Error("leading");
  if (strip("// d\n// m\n\nconst a = 1;\n") !== "const a = 1;\n")
    throw new Error("leading blank");
  if (strip("const a = 1;\n\n// tail\n") !== "const a = 1;\n") throw new Error("trailing blank");
  if (strip("const a = <p>{/* c */}</p>;\n") !== "const a = <p></p>;\n")
    throw new Error("jsx braces");
  if (strip("const s = `// keep`; /* drop */\n") !== "const s = `// keep`;\n")
    throw new Error("template keep");
  if (strip("const x = 1;\n\n\n\n\nconst y = 2;\n") !== "const x = 1;\n\nconst y = 2;\n")
    throw new Error("blank collapse");
  if (strip("a(/* barrier */b);\n") !== "a( b);\n") throw new Error("token barrier");
  if (strip("const a = <b\n  // gone\n  x={1}\n/>;\n") !== "const a = <b\n  x={1}\n/>;\n")
    throw new Error("jsx attr strip");
  if (strip("const a = 1; // gone\n// whole\nconst b = 2;\n") !== "const a = 1;\nconst b = 2;\n")
    throw new Error("line removal");

  console.log("no-comments.mjs: self-test ok");
  return 0;
}

process.exit(main(process.argv.slice(2)));