// Exercise the production bundle with its browser-only simulator. All requests
// are fulfilled locally. No Tauri, device permissions or network are needed.
import { strict as assert } from 'node:assert';
import path from 'node:path';
import { chromium } from 'playwright-core';

const browser = await chromium.launch({ channel: 'chrome', headless: true });
try {
  const page = await browser.newPage({ viewport: { width: 1120, height: 780 }, deviceScaleFactor: 1.5, reducedMotion: 'reduce' });
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  await page.route('**/*', (route) => {
    const url = new URL(route.request().url());
    if (url.hostname !== 'mock.test') return route.abort();
    const file = url.pathname === '/' ? 'index.html' : url.pathname.slice(1);
    return route.fulfill({ path: path.resolve('dist', file) });
  });
  page.setDefaultTimeout(10000);
  await page.goto('http://mock.test/');
  const button = (name) => page.getByRole('button', { name, exact: typeof name === 'string' });
  const see = (text) => page.getByText(text).first().waitFor({ state: 'visible', timeout: 25000 });

  // Capture only the mock bundle. Keep native filenames and credentials out.
  const capture = async (name) => {
    if (!process.env.CAPTURE_WIZARD) return;
    await page.evaluate(() => document.fonts.ready);
    for (const theme of ['dark', 'light']) {
      await page.screenshot({ path: 'wizard/' + theme + '/' + name + '.png', animations: 'disabled' });
      await page.getByTitle(theme === 'dark' ? 'Light mode' : 'Dark mode').click();
    }
  };

  await see('Ready to flash');
  assert(await page.locator('.cardgrid .selectcard:not(:disabled)').evaluateAll(cards =>
    cards.length > 0 && cards.every(card => card.scrollWidth <= card.clientWidth + 1)));
  await capture('choose-image');

  // Releases flow dev -> beta -> stable, so beta and dev list stable images too.
  const piCard = () => button(/Raspberry Pi 3 \/ 4/).first();
  const latestPi = async () => /latest v([\d.]+)/.exec(await piCard().innerText())?.[1];
  const stableLatest = await latestPi();
  assert(stableLatest);
  await piCard().click();
  for (const tab of ['beta', 'dev']) {
    await button(tab).click();
    assert.equal(await latestPi(), stableLatest);
  }
  assert((await page.locator('.versionpanel').innerText()).includes('· stable'));
  await button('Next').click();
  await see('SanDisk Extreme');
  await button(/SanDisk/).click();
  await button('Next').click();
  await see('Pre-configure the device');
  await page.getByRole('switch').first().click();
  assert.equal((await page.locator('#channel').innerText()).trim(), 'dev');
  // An update channel picked here is kept when the release tab changes later.
  const pickUpdateChannel = async (ch) => {
    await page.locator('#channel').click();
    await page.getByRole('option', { name: ch, exact: true }).click();
  };
  await pickUpdateChannel('beta');
  await button('Back').click();
  await button('Back').click();
  await button('stable').click();
  await button('Next').click();
  await see('SanDisk Extreme');
  await button(/SanDisk/).click();
  await button('Next').click();
  await see('Pre-configure the device');
  assert.equal((await page.locator('#channel').innerText()).trim(), 'beta');
  await pickUpdateChannel('stable');
  await page.getByRole('switch').first().click();
  await button('Back').click();
  await button('Back').click();

  await button('Choose x86 Live USB installer').click();
  await see('Boot a UEFI PC');
  assert(await button('Next').isEnabled());
  await button(/Raspberry Pi 3 \/ 4/).first().click();
  await button('Next').click();
  await see('SanDisk Extreme');
  await capture('choose-storage');
  await button(/SanDisk/).click();
  await button('Next').click();
  await see('Pre-configure the device');
  await page.getByRole('switch').first().click();
  assert.equal((await page.locator('#channel').innerText()).trim(), 'stable');
  await capture('customize');
  await page.getByText('Saved profiles & first-boot recovery').click();
  await page.locator('#hostname').fill('receiver-test');
  await page.locator('.subform').getByRole('switch').first().click();
  await page.locator('#ssid').fill('receiver-wifi');
  await page.locator('input[type="password"]').fill('dummy-profile-secret');
  await page.getByLabel('Profile name').fill('My receiver');
  await button('Save profile').click();
  const stored = await page.evaluate(() => JSON.stringify(localStorage));
  assert(!stored.includes('dummy-profile-secret'));
  await page.locator('#hostname').fill('different');
  await button('Load').click();
  assert.equal(await page.locator('#hostname').inputValue(), 'receiver-test');
  assert.equal(await page.locator('input[type="password"]').inputValue(), '');
  await button('Remove').click();
  await button('Back').click();
  await button('Back').click();

  await button(/Custom image/).click();
  assert(await button('Next').isDisabled());
  await button('Choose image file').click();
  await see('Change file');
  await capture('custom-image');
  const hash = page.getByLabel('File SHA-256');
  await hash.fill('wrong checksum');
  assert(await button('Next').isDisabled());
  await hash.fill('a'.repeat(64));
  assert(await button('Next').isEnabled());
  await button('Next').click();
  await see('SanDisk Extreme');
  assert(await button('Next').isDisabled());
  await button(/SanDisk/).click();
  await button('Next').click();
  await see('Check the image and drive');
  await capture('review');
  await button('Write custom image').click();
  await see('Erase and write?');
  assert((await page.locator('.modal').innerText()).includes('receiver-backup.img.xz'));
  await button('Erase & write').click();
  await see('Checking image integrity and expanded size');
  await see('Writing image to device');
  await capture('writing');
  await see('Image written');
  assert.equal(await button('Find my receiver').count(), 0);

  await button('Flash another').click();
  await button(/Custom image/).click();
  await button('Choose image file').click();
  await page.getByRole('switch', { name: 'This file is an Airwaves OS image' }).click();
  await button('Next').click();
  await button(/Kingston/).click();
  await button('Next').click();
  await see('Pre-configure the device');
  assert.equal(await page.getByRole('switch').first().getAttribute('aria-checked'), 'false');
  await button('Write Airwaves OS').click();
  await button('Erase & write').click();
  await page.locator('.flash').getByRole('button', { name: 'Cancel' }).click();
  await see('Flash cancelled');
  await button('Flash another').click();
  await button(/Raspberry Pi 3 \/ 4/).first().click();
  await button('Next').click();
  await button(/SanDisk/).click();
  await button('Next').click();
  await button('Write Airwaves OS').click();
  await button('Erase & write').click();
  await see('Downloading image');
  await see('Ready to boot');
  await capture('done');
  assert.equal(await button('Find my receiver').count(), 1);
  await button('Find receivers on this network').click();
  await see('airwaves-demo.local');
  await page.getByText('Diagnostics & export').click();
  const report = await page.locator('details.utility pre').innerText();
  assert(!report.includes('/dev/') && !report.includes('receiver-wifi'));
  assert.deepEqual(errors, []);
  console.log('Release channels, custom image, SHA-256, drive reset, first boot and cancellation flows passed.');
} finally {
  await browser.close();
}
