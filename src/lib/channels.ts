import type { CatalogImage, Channel } from '../types';
import { compareVersions } from './format';

const ORDER: Channel[] = ['stable', 'beta', 'dev'];

/**
 * Releases flow dev -> beta -> stable, so beta carries every stable release
 * and dev carries every beta and stable one. List a board's images for a
 * channel, newest first. When a version was published on more than one
 * channel, keep the build closest to the chosen channel.
 */
export function channelImages(images: CatalogImage[], device: string, channel: Channel): CatalogImage[] {
  const limit = ORDER.indexOf(channel);
  const byVersion = new Map<string, CatalogImage>();
  for (const image of images) {
    const rank = ORDER.indexOf(image.channel);
    if (image.device !== device || rank < 0 || rank > limit) continue;
    const seen = byVersion.get(image.osVersion);
    if (!seen || ORDER.indexOf(seen.channel) < rank) byVersion.set(image.osVersion, image);
  }
  return [...byVersion.values()].sort((a, b) => compareVersions(b.osVersion, a.osVersion));
}
