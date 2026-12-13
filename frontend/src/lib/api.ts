// This is the only module that knows which desktop shell hosts the frontend.
import type { CatalogOptions, DesktopBridge } from './types';
import type { TreeDesktopBridge } from './desktop-tree';

declare global {
  interface Window {
    pywebview?: {
      api: DesktopBridge & TreeDesktopBridge;
      state: EventTarget & { maximized?: boolean };
    };
  }
}

export async function bridge(): Promise<DesktopBridge & TreeDesktopBridge> {
  if (window.pywebview?.api) return window.pywebview.api;
  return new Promise((resolve, reject) => {
    const ready = () => {
      clearTimeout(timer);
      window.removeEventListener('pywebviewready', ready);
      if (window.pywebview?.api) resolve(window.pywebview.api);
      else reject(new Error('The desktop connection is unavailable. Restart FileHarbor.'));
    };
    const timer = setTimeout(() => {
      window.removeEventListener('pywebviewready', ready);
      reject(new Error('Open FileHarbor with the desktop launcher to scan this computer.'));
    }, 12000);
    window.addEventListener('pywebviewready', ready);
  });
}

export const api = {
  async windowAction(action: Parameters<DesktopBridge['window_action']>[0]) {
    return (await bridge()).window_action(action);
  },
  async resizeWindow(width: number, height: number) {
    return (await bridge()).resize_window(width, height);
  },
  async observeWindowMaximized(update: (maximized: boolean) => void) {
    await bridge();
    const state = window.pywebview?.state;
    if (!state) return;
    const listener = () => update(state.maximized === true);
    state.addEventListener('change', listener);
    listener();
    return () => state.removeEventListener('change', listener);
  },
  async status() {
    return (await bridge()).get_status();
  },
  async snapshot(options: CatalogOptions) {
    return (await bridge()).get_snapshot(options);
  },
  async startScan() {
    return (await bridge()).start_scan();
  },
  async stopScan() {
    return (await bridge()).stop_scan();
  },
  async quarantine(ids: number[], marked: boolean, expectedPaths: Record<string, string>) {
    return (await bridge()).set_quarantine(ids, marked, expectedPaths);
  },
};
