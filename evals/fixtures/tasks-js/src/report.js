// The report of what is still open.

import { openTasks } from "./tasks.js";
import { formatTask } from "./format.js";

export function openReport() {
  const open = openTasks();
  if (open.length === 0) {
    return "Nothing to do.";
  }
  return open.map(formatTask).join("\n");
}
