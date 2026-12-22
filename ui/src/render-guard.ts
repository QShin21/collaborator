/**
 * Coordinates safe full-DOM rebuilds without re-entry, blur-during-detach,
 * focus-triggered refetch loops, or IME composition interruption (Rework #1, #5, #7).
 */
export class RenderScheduler {
  private readonly renderFn: () => void;
  private rendering = false;
  private pending = false;
  private composing = false;
  private restoringFocus = false;
  private pressed = false;

  constructor(renderFn: () => void) {
    this.renderFn = renderFn;
  }

  get isRendering(): boolean {
    return this.rendering;
  }

  get isComposing(): boolean {
    return this.composing;
  }

  get hasPending(): boolean {
    return this.pending;
  }

  /** True while DOM is being cleared/rebuilt so detached-input blur handlers skip saving. */
  isSuppressingBlur(): boolean {
    return this.rendering;
  }

  /** True while focus is being restored programmatically so focus handlers skip fetching. */
  isRestoringFocus(): boolean {
    return this.restoringFocus;
  }

  withProgrammaticFocus(fn: () => void): void {
    const prev = this.restoringFocus;
    this.restoringFocus = true;
    try {
      fn();
    } finally {
      this.restoringFocus = prev;
    }
  }

  /** An element replaced between press and release never gets its click: what comes then is drawn after. */
  watchPresses(container: HTMLElement): void {
    container.addEventListener("click", () => (this.pressed = false), true);
    container.addEventListener("pointerdown", (e) => {
      if (e.button !== 0) return;
      this.pressed = true;
      const ends = new AbortController();
      const end = (): void => {
        ends.abort();
        // After the click, which comes right behind the release.
        setTimeout(() => {
          this.pressed = false;
          if (this.pending) this.requestRender();
        });
      };
      for (const type of ["pointerup", "pointercancel", "blur"]) window.addEventListener(type, end, { signal: ends.signal });
    });
  }

  beginComposition(): void {
    this.composing = true;
  }

  endComposition(): void {
    this.composing = false;
    if (this.pending && !this.rendering) {
      this.requestRender();
    }
  }

  requestRender(): void {
    if (this.composing || this.pressed || this.rendering) {
      this.pending = true;
      return;
    }
    let guard = 0;
    this.pending = true;
    while (this.pending && !this.composing && guard < 10) {
      this.pending = false;
      this.rendering = true;
      try {
        this.renderFn();
      } finally {
        this.rendering = false;
      }
      guard++;
    }
  }
}

/**
 * Data-driven action lock shared across sibling buttons of the same item (Rework #2, #3).
 * Because state lives here rather than on DOM nodes, rebuilds preserve disabled + spinner state.
 */
export class BusyLock {
  private readonly active = new Map<string, string>();

  isLocked(group: string): boolean {
    return this.active.has(group);
  }

  get isAnyLocked(): boolean {
    return this.active.size > 0;
  }

  isActiveButton(group: string, buttonKey: string): boolean {
    return this.active.get(group) === buttonKey;
  }

  tryAcquire(group: string, buttonKey: string): boolean {
    if (this.active.has(group)) return false;
    this.active.set(group, buttonKey);
    return true;
  }

  release(group: string): void {
    this.active.delete(group);
  }

  clear(): void {
    this.active.clear();
  }
}

/**
 * Ask input should only clear after submit succeeds if the user has not edited it while waiting (#15).
 */
export function shouldClearAskDraft(currentDraft: string, submittedTrimmed: string): boolean {
  return currentDraft.trim() === submittedTrimmed;
}
