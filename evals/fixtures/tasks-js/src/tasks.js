// A task list kept in memory.

let nextId = 1;
const tasks = [];

export function addTask(title) {
  const task = { id: nextId++, title, done: false };
  tasks.push(task);
  return task;
}

export function completeTask(id) {
  const task = tasks.find((t) => t.id === id);
  if (!task) {
    throw new Error(`no task ${id}`);
  }
  task.done = true;
  return task;
}

export function openTasks() {
  return tasks.filter((t) => !t.done);
}
