import { Check, Circle, CircleDot } from "lucide-react";
import type { Task } from "../core/types.gen";

/** The chat's task list: pending, in progress, done, notes, with nesting. */
export function TaskList({ tasks }: { tasks: Task[] }) {
  if (tasks.length === 0) {
    return <p className="px-4 py-6 text-center text-[12.5px] text-ink-3">No tasks yet.</p>;
  }
  const items = tasks.filter((t) => t.state !== "note");
  const done = items.filter((t) => t.state === "done").length;
  const pct = items.length ? Math.round((done / items.length) * 100) : 0;
  return (
    <div className="px-3 py-3">
      <div className="mb-3 px-1">
        <div className="mb-1.5 flex items-baseline justify-between text-[11.5px]">
          <span className="text-ink-2">
            <span className="font-semibold text-ink tabular-nums">{done}</span> of{" "}
            <span className="tabular-nums">{items.length}</span> done
          </span>
          <span className="text-ink-3 tabular-nums">{pct}%</span>
        </div>
        <div className="h-1 overflow-hidden rounded-full bg-raised">
          <div
            className="h-full rounded-full bg-ok transition-[width] duration-500"
            style={{ width: `${pct}%` }}
          />
        </div>
      </div>
      <ul aria-label="Tasks" className="space-y-px">
        {tasks.map((task) => (
          <li
            key={task.id}
            data-state={task.state}
            style={{ paddingLeft: `${task.depth * 18 + 4}px` }}
            className={`flex items-start gap-2 rounded-md py-[5px] pr-2 text-[12.5px] leading-snug ${
              task.state === "in_progress" ? "bg-accent-soft/70" : ""
            }`}
          >
            {task.state === "done" && (
              <span className="mt-px flex h-[15px] w-[15px] shrink-0 items-center justify-center rounded-full bg-ok text-white">
                <Check size={10} strokeWidth={3} aria-label="Done" />
              </span>
            )}
            {task.state === "in_progress" && (
              <CircleDot
                size={15}
                aria-label="In progress"
                className="mt-px shrink-0 text-accent"
              />
            )}
            {task.state === "pending" && (
              <Circle size={15} aria-label="Pending" className="mt-px shrink-0 text-line-strong" />
            )}
            {task.state === "note" ? (
              <span className="text-[12px] text-ink-3 italic">{task.text}</span>
            ) : (
              <span
                className={
                  task.state === "done"
                    ? "text-ink-3 line-through decoration-line-strong"
                    : task.state === "in_progress"
                      ? "font-medium text-ink"
                      : "text-ink-2"
                }
              >
                {task.text}
              </span>
            )}
          </li>
        ))}
      </ul>
    </div>
  );
}
