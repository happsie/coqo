// SPDX-License-Identifier: Apache-2.0
// Generated from crates/protocol by `COQO_BLESS=1 cargo test -p coqo-protocol schema`.
// Do not edit. Types for mods: the view tree, its actions, `view/event`
// and the stdio messages (`initialize`, `shutdown`, `log`).

/** A table column's alignment. */
export type Align = "start" | "center" | "end";

/** A small coloured pill's content: a row's badge or a table cell's badge. */
export type BadgeSpec = {
  text: string;
  tone?: Tone;
};

/** How a `button` looks. */
export type ButtonStyle = "primary" | "secondary" | "danger";

/** A table cell: plain text, or a badge. */
export type Cell = string | BadgeSpec;

/** One column of a `table`. */
export type Column = {
  align?: Align;
  id: string;
  title?: string | null;
};

/** `initialize`'s `coqo`. */
export type CoqoInfo = {
  /** Coqo's version, `0.4.2`. */
  version: string;
};

/** Which way a `stack` lays its children. */
export type Direction = "vertical" | "horizontal";

/** The space between a `stack`'s children. */
export type Gap = "none" | "small" | "normal";

/** Params of `initialize`. */
export type InitializeParams = {
  /** The mod API coqod speaks with this mod: its manifest's `api`. */
  api: number;
  /** Which Coqo it runs in. */
  coqo: CoqoInfo;
  /** The `coqo` permissions the user granted, by id (`workspace.read`). */
  granted: Array<string>;
  /** The protocol methods this Coqo lets a mod call (with their permission granted), for feature checks. */
  methods: Array<string>;
  /** The mod itself. */
  mod: ModSelf;
  /** The view tree primitives this Coqo draws, for feature checks. */
  primitives: Array<string>;
};

/** Result of `initialize`. */
export type InitializeResult = {
  /** The mod API the mod speaks; must equal its manifest's `api`. */
  api: number;
};

/** A log line's level. */
export type LogLevel = "error" | "warn" | "info" | "debug";

/** Params of `log`. */
export type LogParams = {
  /** How much it matters. */
  level: LogLevel;
  /** The line. Longer than 8 KiB is cut. */
  message: string;
};

/** `initialize`'s `mod`: where the mod is. */
export type ModSelf = {
  /** Its own data folder, kept across updates (`COQO_MOD_DATA`). */
  dataDir: string;
  /** Its folder (also its working directory and `COQO_MOD_DIR`). */
  dir: string;
  /** Its id, as in its manifest. */
  id: string;
};

/** A row's status, drawn as a dot (`running` is a spinner). */
export type RowStatus = "ok" | "warn" | "error" | "info" | "running";

/** One choice of a `select`. */
export type SelectOption = {
  label?: string | null;
  value: string;
};

/** Params of `shutdown`: none. */
export type ShutdownParams = Record<string, unknown>;

/** Result of `shutdown`: `{}`. */
export type ShutdownResult = Record<string, unknown>;

/** One row of a `table`. `cells` maps a column's `id` to its cell. */
export type TableRow = {
  cells?: Record<string, unknown>;
  key?: string | null;
  onClick?: ViewAction | null;
};

/** How a node's text or badge is coloured. The theme decides what each means: `ok` is sage, `warn` sand, `error` rose and `info` blue. */
export type Tone = "default" | "muted" | "ok" | "warn" | "error" | "info";

/** What a click does. The host performs it, in the window the click came from; a mod can't act on its own. */
export type ViewAction = {
  id: string;
  type: "event";
} | {
  column?: number | null;
  line?: number | null;
  path: string;
  type: "open_file";
} | {
  commit?: string | null;
  path?: string | null;
  root?: string | null;
  type: "open_diff";
} | {
  type: "open_url";
  url: string;
} | {
  params?: unknown;
  tab: string;
  type: "open_tab";
} | {
  proposal: string;
  type: "open_proposal";
} | {
  id: string;
  type: "command";
};

/** `view/event`'s payload: what the user did in a view. */
export type ViewEvent = {
  id: string;
  kind: ViewEventKind;
  /** The input's or select's value, for `submit` and `change`. */
  value?: string | null;
  /** The current value of every `input` and `select` in the view, by id, from the window that sent the event. */
  values?: Record<string, unknown>;
};

/** What kind of gesture an event reports. */
export type ViewEventKind = "click" | "submit" | "change";

/** One node of a view tree. */
export type ViewNode = {
  children?: Array<ViewNode>;
  direction?: Direction;
  gap?: Gap;
  type: "stack";
} | {
  /** Buttons in the section's header. */
  actions?: Array<ViewNode>;
  children?: Array<ViewNode>;
  collapsed?: boolean;
  title: string;
  type: "section";
} | {
  level?: number | null;
  text: string;
  type: "heading";
} | {
  mono?: boolean;
  text: string;
  tone?: Tone;
  type: "text";
} | {
  text: string;
  type: "markdown";
} | {
  language?: string | null;
  text: string;
  type: "code";
} | {
  text: string;
  tone?: Tone;
  type: "badge";
} | {
  label?: string | null;
  type: "progress";
  value?: number | null;
} | {
  children?: Array<ViewNode>;
  empty?: string | null;
  type: "list";
} | {
  /** Buttons shown while the row is hovered. */
  actions?: Array<ViewNode>;
  badges?: Array<BadgeSpec>;
  children?: Array<ViewNode>;
  /** Shown in the tooltip. */
  description?: string | null;
  /** Right-aligned. */
  detail?: string | null;
  /** Initial state of a row with `children`. */
  expanded?: boolean;
  /** A kebab-case Lucide icon name; an unknown name draws nothing. */
  icon?: string | null;
  /** Identifies the row across renders, for its expanded state. */
  key?: string | null;
  onClick?: ViewAction | null;
  status?: RowStatus | null;
  title: string;
  type: "row";
} | {
  columns?: Array<Column>;
  rows?: Array<TableRow>;
  type: "table";
} | {
  action?: ViewNode | null;
  icon?: string | null;
  text?: string | null;
  title?: string | null;
  type: "empty";
} | {
  action?: ViewAction | null;
  disabled?: boolean;
  icon?: string | null;
  id?: string | null;
  label: string;
  style?: ButtonStyle;
  type: "button";
} | {
  id: string;
  multiline?: boolean;
  placeholder?: string | null;
  secret?: boolean;
  type: "input";
  value?: string | null;
} | {
  id: string;
  options?: Array<SelectOption>;
  type: "select";
  value?: string | null;
};

