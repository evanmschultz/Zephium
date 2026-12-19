/*
 * Applets in the browser, in words. English only for now, like Settings ›
 * Applets: these move to the message catalogs when applets are translated.
 */
export const appletCopy = {
  group: "Applets",
  open: (name: string) => `Open ${name}`,
  opening: (name: string) => `Opening ${name}…`,
  notReady: (name: string) => `${name} is not on this Mac yet; opening it fetches it`,
  refused: (name: string, why: string) => `${name} did not open: ${why}`,
  band: (name: string) => `${name}, applet`,
  back: "Back to browser",
  backKeys: "Command Option B",
};
