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
  beside: "Show beside the browser",
  besideLabel: (name: string) => `Show ${name} beside the browser`,
  sideBar: (name: string) => `${name}, applet beside the page`,
  whole: "Whole window",
  wholeLabel: (name: string) => `Show ${name} in the whole window`,
  otherSide: (right: boolean) => (right ? "Move left" : "Move right"),
  otherSideLabel: (name: string, right: boolean) =>
    `Move ${name} to the ${right ? "left" : "right"} side`,
  close: "Close",
  closeLabel: (name: string) => `Close ${name}`,
  switchKeys: "F6",
  switchHint: (name: string) => `F6 moves the keyboard between ${name} and the page`,
  divider: (name: string) => `Resize ${name} and page`,
  dividerValue: (name: string, share: number, right: boolean) =>
    right
      ? `page ${100 - share} percent, ${name} ${share} percent`
      : `${name} ${share} percent, page ${100 - share} percent`,
};
