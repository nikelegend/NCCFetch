const HOST = "com.ncclabs.nccfetch";
const MENU = "nccfetch-send";
const pending = new Set();
function validUrl(s) {
  try {
    const u = new URL(s);
    return s.length <= 16384 && !/[\x00-\x1f\x7f]/.test(s) &&
      ["http:", "https:"].includes(u.protocol) && u.hostname && !u.username && !u.password;
  } catch { return false; }
}
function api(fn, ...args) {
  return new Promise((resolve, reject) => fn(...args, result => {
    const error = chrome.runtime.lastError;
    error ? reject(new Error(error.message)) : resolve(result);
  }));
}
async function status(key) {
  await chrome.storage.local.set({ lastStatus: key });
  chrome.action.setBadgeText({ text: key === "accepted" ? "OK" : "!" });
  chrome.action.setBadgeBackgroundColor({ color: key === "accepted" ? "#20a875" : "#df6d38" });
}
async function send(url) {
  if (!validUrl(url)) return false;
  try {
    const reply = await api(chrome.runtime.sendNativeMessage.bind(chrome.runtime), HOST, { type: "download", url });
    return reply?.ok === true;
  } catch { return false; }
}
async function setup() {
  const { language = "vi" } = await chrome.storage.local.get("language");
  await api(chrome.contextMenus.removeAll.bind(chrome.contextMenus));
  chrome.contextMenus.create({
    id: MENU, title: (language === "en" || language === "zh-CN") ? "Download with NCCFetch" : "Tải bằng NCCFetch",
    contexts: ["link", "image", "audio", "video"]
  });
}
chrome.runtime.onInstalled.addListener(() => { setup().catch(() => {}); });
chrome.runtime.onStartup.addListener(() => { setup().catch(() => {}); });
chrome.storage.onChanged.addListener((changes, area) => {
  if (area === "local" && changes.language) setup().catch(() => {});
});
chrome.contextMenus.onClicked.addListener(async (info, tab) => {
  if (info.menuItemId !== MENU || tab?.incognito) return;
  const url = info.linkUrl || info.srcUrl || "";
  await status(await send(url) ? "accepted" : "rejected");
});
chrome.runtime.onMessage.addListener((message, sender, reply) => {
  if (sender.id !== chrome.runtime.id || sender.tab?.incognito ||
      message?.type !== "manualDownload") return false;
  send(message.url || "").then(async ok => {
    await status(ok ? "accepted" : "rejected").catch(() => {});
    reply({ ok });
  });
  return true;
});
chrome.downloads.onCreated.addListener(async item => {
  if (pending.has(item.id) || item.incognito || item.danger !== "safe" ||
      item.state !== "in_progress" || item.paused || !validUrl(item.url)) return;
  const { autoCapture = false } = await chrome.storage.local.get("autoCapture");
  if (!autoCapture) return;
  pending.add(item.id);
  let paused = false, accepted = false;
  try {
    await api(chrome.downloads.pause.bind(chrome.downloads), item.id);
    paused = true;
    const [current] = await api(chrome.downloads.search.bind(chrome.downloads), { id: item.id });
    if (!current || current.state !== "in_progress" || !current.paused ||
        current.danger !== "safe") return;
    // Prefer the initial URL: redirects can contain sensitive one-time tokens.
    accepted = await send(item.url);
    if (accepted) {
      await api(chrome.downloads.cancel.bind(chrome.downloads), item.id);
      const [after] = await api(chrome.downloads.search.bind(chrome.downloads), { id: item.id });
      // A tiny original may complete during the handoff. Never delete it.
      await status(!after || after.state === "interrupted" ? "accepted" : "cancelFailed");
    } else {
      await status("rejected");
    }
  } catch {
    await status(accepted ? "cancelFailed" : "rejected").catch(() => {});
  } finally {
    if (paused && !accepted) {
      try { await api(chrome.downloads.resume.bind(chrome.downloads), item.id); }
      catch { await status("resumeFailed").catch(() => {}); }
    }
    pending.delete(item.id);
  }
});
