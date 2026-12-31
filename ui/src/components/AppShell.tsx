import { useEffect, useState, type KeyboardEvent, type PointerEvent, type ReactNode } from "react";
import {
  clampPanelWidth,
  PANEL_DEFAULT_WIDTH,
  PANEL_KEY_STEP,
  PANEL_MAX_WIDTH,
  PANEL_MIN_WIDTH,
} from "./panelWidth";

export const SIDEBAR_WIDTH = 240;

export interface AppShellProps {
  sidebar: ReactNode;
  chat: ReactNode;
  /** Right panel content. Leave it out (or pass null) when the panel is closed. */
  rightPanel?: ReactNode;
}

interface Drag {
  startX: number;
  startWidth: number;
}

/** Three-region layout: sidebar, chat, and a resizable right panel that can be closed. */
export function AppShell({ sidebar, chat, rightPanel }: AppShellProps) {
  const [panelWidth, setPanelWidth] = useState(PANEL_DEFAULT_WIDTH);
  const [drag, setDrag] = useState<Drag | null>(null);

  useEffect(() => {
    if (!drag) return;
    const onMove = (event: globalThis.PointerEvent) => {
      // The panel sits on the right, so moving the pointer left widens it.
      setPanelWidth(clampPanelWidth(drag.startWidth + (drag.startX - event.clientX)));
    };
    const onUp = () => setDrag(null);
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onUp);
    window.addEventListener("pointercancel", onUp);
    return () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onUp);
      window.removeEventListener("pointercancel", onUp);
    };
  }, [drag]);

  const onHandlePointerDown = (event: PointerEvent<HTMLDivElement>) => {
    event.preventDefault();
    setDrag({ startX: event.clientX, startWidth: panelWidth });
  };

  const onHandleKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (event.key === "ArrowLeft") {
      setPanelWidth((w) => clampPanelWidth(w + PANEL_KEY_STEP));
    } else if (event.key === "ArrowRight") {
      setPanelWidth((w) => clampPanelWidth(w - PANEL_KEY_STEP));
    } else {
      return;
    }
    event.preventDefault();
  };

  return (
    <div
      className={`flex h-screen w-screen overflow-hidden bg-canvas text-ink ${drag ? "cursor-col-resize select-none" : ""}`}
    >
      <aside
        data-region="sidebar"
        style={{ width: `${SIDEBAR_WIDTH}px` }}
        className="flex shrink-0 flex-col border-r border-line bg-sunken"
      >
        {sidebar}
      </aside>
      <main data-region="chat" className="flex min-w-0 flex-1 flex-col">
        {chat}
      </main>
      {rightPanel != null && (
        <>
          <div
            role="separator"
            aria-label="Resize right panel"
            aria-orientation="vertical"
            aria-valuemin={PANEL_MIN_WIDTH}
            aria-valuemax={PANEL_MAX_WIDTH}
            aria-valuenow={panelWidth}
            tabIndex={0}
            onPointerDown={onHandlePointerDown}
            onKeyDown={onHandleKeyDown}
            className="group relative w-px shrink-0 cursor-col-resize bg-line focus:outline-none"
          >
            <span className="absolute inset-y-0 -left-[3px] w-[7px] group-hover:bg-accent/20 group-focus:bg-accent/30" />
          </div>
          <aside
            data-region="rightPanel"
            style={{ width: `${panelWidth}px` }}
            className="flex shrink-0 flex-col bg-sunken"
          >
            {rightPanel}
          </aside>
        </>
      )}
    </div>
  );
}
