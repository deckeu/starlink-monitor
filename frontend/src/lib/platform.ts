// Android / iPhone / iPad (the Tauri mobile app, or a mobile browser in dev): full-screen app,
// no tray, no panel to hide, no "start at login", no window resizing.
const ua = navigator.userAgent;
export const isMobile = /Android|iPhone|iPad|iPod/.test(ua) || (ua.includes("Macintosh") && navigator.maxTouchPoints > 1);
export const isWindows = ua.includes("Windows");
export const isAndroid = ua.includes("Android");
