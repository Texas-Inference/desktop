/**
 * Third-party notices for Settings, About (spec 10.3). Every production
 * dependency of the UI is listed (a test checks `package.json` against
 * it). The Rust and Goose notices ship as THIRD_PARTY_NOTICES files built
 * by cargo-about (harness/about.toml).
 */
export interface Notice {
  name: string;
  license: string;
  /** Shown as a credit line. */
  credit?: string;
}

export const UI_NOTICES: Notice[] = [
  { name: "react", license: "MIT", credit: "Meta Platforms, Inc. and affiliates" },
  { name: "react-dom", license: "MIT", credit: "Meta Platforms, Inc. and affiliates" },
  {
    name: "@xyflow/react",
    license: "MIT",
    credit:
      "React Flow by xyflow (webkid GmbH). The Graph view is built on it. Its attribution link is hidden inside the app because the webview cannot follow links, so the credit lives here.",
  },
  { name: "@tanstack/react-virtual", license: "MIT", credit: "Tanner Linsley" },
  { name: "@codemirror/state", license: "MIT", credit: "Marijn Haverbeke and others" },
  { name: "@codemirror/view", license: "MIT", credit: "Marijn Haverbeke and others" },
  { name: "@codemirror/language", license: "MIT", credit: "Marijn Haverbeke and others" },
  { name: "@codemirror/merge", license: "MIT", credit: "Marijn Haverbeke and others" },
  { name: "@codemirror/lang-markdown", license: "MIT", credit: "Marijn Haverbeke and others" },
  { name: "@codemirror/lang-javascript", license: "MIT", credit: "Marijn Haverbeke and others" },
  { name: "@codemirror/lang-json", license: "MIT", credit: "Marijn Haverbeke and others" },
  { name: "@xterm/xterm", license: "MIT", credit: "The xterm.js authors" },
  { name: "@xterm/addon-fit", license: "MIT", credit: "The xterm.js authors" },
  {
    name: "react-markdown",
    license: "MIT",
    credit: "Espen Hovlandsdal and the unified collective",
  },
  { name: "remark-gfm", license: "MIT", credit: "Titus Wormer" },
  { name: "zustand", license: "MIT", credit: "Paul Henschel and the Poimandres collective" },
  { name: "lucide-react", license: "ISC", credit: "Lucide contributors" },
  { name: "@tauri-apps/api", license: "Apache-2.0 OR MIT", credit: "The Tauri Programme" },
];

export const CORE_NOTICES: Notice[] = [
  { name: "Tauri", license: "Apache-2.0 OR MIT", credit: "The Tauri Programme" },
  { name: "Goose (ti-agent)", license: "Apache-2.0", credit: "Block, Inc. and the Goose authors" },
  { name: "tokio, hyper, axum, reqwest, rustls", license: "MIT or Apache-2.0" },
];
