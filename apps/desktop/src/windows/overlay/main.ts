import { mountApp } from '../mount';
import OverlayWindow from './OverlayWindow.svelte';
import { tauriSubtitleFeed } from './feed';
import { OverlayCollapse } from './collapse';
import { OverlayFit, OverlayFrame, tauriWindowDriver } from './fit';
import { createOverlayQuick } from './quick';

export default mountApp(OverlayWindow, {
  feed: tauriSubtitleFeed,
  quick: createOverlayQuick(),
  fit: new OverlayFit(tauriWindowDriver()),
  collapse: new OverlayCollapse(tauriWindowDriver()),
  frame: new OverlayFrame(tauriWindowDriver()),
});
