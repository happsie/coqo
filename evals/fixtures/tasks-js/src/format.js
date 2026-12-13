// How a task reads on one line.

export function formatTask(task) {
  const box = task.done ? "[x]" : "[ ]";
  return `${box} #${task.id} ${task.title}`;
}
