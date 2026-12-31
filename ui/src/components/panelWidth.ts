/** Right panel width limits in pixels (spec section 10.2). */
export const PANEL_MIN_WIDTH = 360;
export const PANEL_MAX_WIDTH = 720;
export const PANEL_DEFAULT_WIDTH = 360;
/** Width change per arrow key press on the resize handle. */
export const PANEL_KEY_STEP = 16;

export function clampPanelWidth(width: number): number {
  if (Number.isNaN(width)) return PANEL_DEFAULT_WIDTH;
  return Math.min(PANEL_MAX_WIDTH, Math.max(PANEL_MIN_WIDTH, Math.round(width)));
}
