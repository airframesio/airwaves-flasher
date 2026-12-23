import type { CatalogImage, Channel } from '../types';
import { compareVersions } from './format';

const ORDER: Channel[] = ['stable', 'beta', 'dev'];

/** `v1.0.81` and `1.0.81` are the same release. */
function versionKey(version: string): string {
  return version.trim().replace(/^v/i, '');
}

/**
 * Releases flow dev -> beta -> stable, so beta carries every stable release
 * and dev carries every beta and stable one. List a board's images for a
 * channel, newest first. When a version was published on more than one
 * channel, keep the build closest to the chosen channel, except for `keep`
 * (the selected image): a build added later on a closer channel must not hide
 * the one the user picked.
 */
export function channelImages(
  images: CatalogImage[],
  device: string,
  channel: Channel,
  keep?: string,
): CatalogImage[] {
  const limit = ORDER.indexOf(channel);
  const byVersion = new Map<string, CatalogImage>();
  for (const image of images) {
    const rank = ORDER.indexOf(image.channel);
    if (image.device !== device || rank < 0 || rank > limit) continue;
    const key = versionKey(image.osVersion);
    const seen = byVersion.get(key);
    const kept = keep !== undefined && seen?.id === keep;
    if (!kept && (!seen || image.id === keep || ORDER.indexOf(seen.channel) < rank)) byVersion.set(key, image);
  }
  return [...byVersion.values()].sort((a, b) => compareVersions(b.osVersion, a.osVersion));
}
