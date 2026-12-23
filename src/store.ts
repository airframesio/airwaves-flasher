import { create } from 'zustand';
import {
  type AppSettings,
  type Catalog,
  type CatalogImage,
  type Channel,
  type Customization,
  type DriveInfo,
  type FlashProgress,
  type ImageSource,
  type LocalImage,
  DEFAULT_CATALOG_URL,
  defaultCustomization,
  isCustom,
  validSource,
} from './types';
import * as api from './lib/api';
import { isSupportedImage } from './lib/format';

/** Drop unsupported (legacy) images, then any device left with no images. */
function pruneCatalog(cat: Catalog): Catalog {
  const images = cat.images.filter((i) => isSupportedImage(i.osVersion, i.channel));
  const used = new Set(images.map((i) => i.device));
  const devices = cat.devices.filter((d) => used.has(d.id));
  return { ...cat, images, devices };
}

export type Step = 'image' | 'storage' | 'customize' | 'flash' | 'done';
export const STEPS: Step[] = ['image', 'storage', 'customize', 'flash', 'done'];

const SETTINGS_KEY = 'airwaves-flasher.settings';

function loadSettings(): AppSettings {
  const base: AppSettings = {
    catalogUrl: DEFAULT_CATALOG_URL,
    theme: 'dark',
    verifyAfterWrite: true,
    ejectWhenDone: true,
    cacheHours: 3,
    checkUpdates: true,
  };
  try {
    const raw = localStorage.getItem(SETTINGS_KEY);
    if (raw) return { ...base, ...JSON.parse(raw) };
  } catch {
    /* ignore */
  }
  return base;
}

function persistSettings(s: AppSettings) {
  try {
    localStorage.setItem(SETTINGS_KEY, JSON.stringify(s));
  } catch {
    /* ignore */
  }
}

export function applyTheme(theme: 'dark' | 'light') {
  document.documentElement.setAttribute('data-theme', theme);
}

interface FlasherState {
  step: Step;
  settings: AppSettings;

  catalog: Catalog | null;
  catalogLoading: boolean;
  catalogError: string | null;

  source: ImageSource | null;
  /** Release channel chosen in the image step. Also the default update channel. */
  releaseChannel: Channel;
  /**
   * The update channel was picked in the customize step or came from a saved
   * profile. The release tab then stops changing it.
   */
  updateChannelChosen: boolean;
  drive: DriveInfo | null;
  customization: Customization;

  progress: FlashProgress | null;
  logs: string[];
  flashError: string | null;
  flashWarning: string | null;

  // actions
  init: () => void;
  goto: (s: Step) => void;
  next: () => void;
  back: () => void;

  loadCatalog: (force?: boolean) => Promise<void>;
  chooseImage: (image: CatalogImage, channel?: Channel) => void;
  setReleaseChannel: (channel: Channel) => void;
  chooseUpdateChannel: (channel: Channel | '') => void;
  chooseLocal: (file: LocalImage) => void;
  clearSource: () => void;
  chooseDrive: (d: DriveInfo | null) => void;
  setCustomization: (patch: Partial<Customization>) => void;
  updateSettings: (patch: Partial<AppSettings>) => void;

  beginFlash: () => Promise<void>;
  cancelFlash: () => Promise<void>;
  reset: () => void;
}

let unsubProgress: (() => void) | null = null;
let unsubLog: (() => void) | null = null;

export const useFlasher = create<FlasherState>((set, get) => ({
  step: 'image',
  settings: loadSettings(),
  catalog: null,
  catalogLoading: false,
  catalogError: null,
  source: null,
  releaseChannel: 'stable',
  updateChannelChosen: false,
  drive: null,
  customization: defaultCustomization(),
  progress: null,
  logs: [],
  flashError: null,
  flashWarning: null,

  init: () => {
    applyTheme(get().settings.theme);
    void get().loadCatalog();
  },

  goto: (s) => set({ step: s }),

  next: () => {
    const { step } = get();
    const i = STEPS.indexOf(step);
    if (i < STEPS.length - 1) set({ step: STEPS[i + 1] });
  },

  back: () => {
    const { step } = get();
    const i = STEPS.indexOf(step);
    if (i > 0) set({ step: STEPS[i - 1] });
  },

  loadCatalog: async (force = false) => {
    if (get().catalogLoading) return;
    if (get().catalog && !force) return;
    set({ catalogLoading: true, catalogError: null });
    try {
      const cat = await api.fetchCatalog(get().settings.catalogUrl);
      set({ catalog: pruneCatalog(cat), catalogLoading: false });
    } catch (e) {
      set({
        catalogError: e instanceof Error ? e.message : String(e),
        catalogLoading: false,
      });
    }
  },

  chooseImage: (image, channel = image.channel) => {
    // Beta and dev also list older channels' releases. Default the update
    // channel to the release channel chosen, not the image's own channel.
    set((st) => {
      const previous = st.source?.kind === 'catalog' ? st.source.image : null;
      // Keep the drive on a metadata-only refresh. Reconfirm it for new media.
      const sameImage = previous && previous.id === image.id &&
        previous.device === image.device && previous.channel === image.channel &&
        previous.osVersion === image.osVersion && previous.url === image.url &&
        previous.compression === image.compression && previous.downloadSha256 === image.downloadSha256 &&
        previous.sha256 === image.sha256 && previous.minStorageBytes === image.minStorageBytes &&
        previous.extractSize === image.extractSize;
      return {
        source: { kind: 'catalog', image },
        releaseChannel: channel,
        drive: sameImage ? st.drive : null,
        customization: {
          ...st.customization,
          channel: st.updateChannelChosen || (previous && st.releaseChannel === channel)
            ? st.customization.channel || channel
            : channel,
        },
      };
    });
  },

  // Choosing a release tab is explicit, so the update channel follows it,
  // unless the user already picked one or loaded it from a profile.
  setReleaseChannel: (channel) => set((st) => st.releaseChannel === channel ? {} : {
    releaseChannel: channel,
    customization: st.updateChannelChosen ? st.customization : { ...st.customization, channel },
  }),

  // An empty channel (a profile saved without one) goes back to the default,
  // the release tab for catalog images, and lets the tab change it again.
  chooseUpdateChannel: (channel) => set((st) => ({
    updateChannelChosen: !!channel,
    customization: {
      ...st.customization,
      channel: channel || (st.source?.kind === 'catalog' ? st.releaseChannel : ''),
    },
  })),

  chooseLocal: (file) => set({
    source: { kind: 'local', file }, drive: null, customization: defaultCustomization(),
    updateChannelChosen: false,
  }),

  clearSource: () => set({
    source: null, drive: null, customization: defaultCustomization(), updateChannelChosen: false,
  }),

  chooseDrive: (d) => set({ drive: d }),

  setCustomization: (patch) =>
    set((st) => ({ customization: { ...st.customization, ...patch } })),

  updateSettings: (patch) =>
    set((st) => {
      const settings = { ...st.settings, ...patch };
      persistSettings(settings);
      if (patch.theme) applyTheme(patch.theme);
      return { settings };
    }),

  beginFlash: async () => {
    const { source, drive, customization, settings } = get();
    if (!source || !validSource(source) || !drive || !drive.removable || drive.system ||
        drive.readOnly || !(drive.sizeBytes > 0) || get().step !== 'customize') return;
    set({ step: 'flash', flashError: null, flashWarning: null, logs: [], progress: { phase: 'preparing', fraction: 0, bytesProcessed: 0, bytesTotal: 0, speedBps: 0, etaSecs: 0, message: 'Preparing…' } });

    unsubProgress?.();
    unsubLog?.();
    unsubProgress = api.onProgress((p) => {
      set({ progress: p });
      if (p.warning) {
        set((st) => ({ flashWarning: p.warning!, logs: [...st.logs.slice(-400), `Warning: ${p.warning}`] }));
      }
      if (p.phase === 'done') set({ step: 'done' });
      if (p.phase === 'cancelled') {
        set({ flashError: 'The operation was cancelled. If writing had started, flash the drive again before using it.', step: 'done' });
      }
      if (p.phase === 'error') set({ flashError: p.message, step: 'done' });
    });
    unsubLog = api.onLog((line) =>
      set((st) => ({ logs: [...st.logs.slice(-400), line] })),
    );

    try {
      await api.startFlash({
        source,
        device: drive,
        customization: isCustom(source) || !customization.enabled ? defaultCustomization() : customization,
        verify: settings.verifyAfterWrite,
        eject: settings.ejectWhenDone,
        cacheSeconds: Math.max(0, Math.round((settings.cacheHours || 0) * 3600)),
      });
    } catch (e) {
      set({ flashError: e instanceof Error ? e.message : String(e), step: 'done' });
    }
  },

  cancelFlash: async () => {
    await api.cancelFlash();
  },

  reset: () => {
    unsubProgress?.();
    unsubLog?.();
    unsubProgress = null;
    unsubLog = null;
    set({
      step: 'image',
      source: null,
      drive: null,
      customization: defaultCustomization(),
      updateChannelChosen: false,
      progress: null,
      logs: [],
      flashError: null,
      flashWarning: null,
    });
  },
}));
