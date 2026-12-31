const words = {
  vi: {
    intro:"Gửi liên kết tải trực tiếp tới ứng dụng Rust trên máy.",
    urlLabel:"Liên kết tải", send:"Tải với NCCFetch", autoLabel:"Tự động bắt tải xuống",
    notice:"Tắt mặc định. Chỉ dùng với tệp HTTP(S) trực tiếp. Liên kết cần đăng nhập hoặc phiên trình duyệt có thể không tải được.",
    accepted:"NCCFetch đã nhận yêu cầu. Kiểm tra tiến trình trong ứng dụng.",
    rejected:"Không gửi được. Kiểm tra đăng ký native host hoặc tải bằng trình duyệt.",
    cancelFailed:"NCCFetch đã nhận yêu cầu nhưng không huỷ được bản tải của trình duyệt. Kiểm tra danh sách tải để tránh trùng.",
    resumeFailed:"Không giao được cho NCCFetch. Hãy tiếp tục tải thủ công trong trình duyệt.",
    sending:"Đang gửi…"
  },
  en: {
    intro:"Send direct links to your desktop download manager.",
    urlLabel:"Download URL", send:"Download with NCCFetch", autoLabel:"Capture browser downloads",
    notice:"Off by default. Direct HTTP(S) files only. Links requiring a sign-in or browser session may not work.",
    accepted:"Link sent. Check your download in NCCFetch.",
    rejected:"Could not send. Check the native host setup or download in the browser.",
    cancelFailed:"NCCFetch accepted the link but the browser download could not be cancelled. Check for duplicates.",
    resumeFailed:"Handoff failed. Resume the download in your browser.",
    sending:"Sending…"
  }
};
const $ = id => document.getElementById(id);
let lang = "vi", lastStatus = "";
function render() {
  const dict = words[lang];
  document.documentElement.lang = lang;
  $("language").value = lang;
  for (const name of ["intro","urlLabel","send","autoLabel","notice"]) $(name).textContent = dict[name];
  $("status").textContent = dict[lastStatus] || "";
  $("status").dataset.error = String(["rejected","cancelFailed","resumeFailed"].includes(lastStatus));
}
async function init() {
  const data = await chrome.storage.local.get(["language","autoCapture","lastStatus"]);
  lang = data.language === "zh-CN" ? "en" : data.language in words ? data.language : "vi";
  lastStatus = data.lastStatus || "";
  $("auto").checked = data.autoCapture === true;
  render();
}
$("language").addEventListener("change", async e => { lang = e.target.value; await chrome.storage.local.set({language:lang}); render(); });
$("auto").addEventListener("change", e => { chrome.storage.local.set({ autoCapture: e.target.checked }); });
$("form").addEventListener("submit", async e => {
  e.preventDefault();
  $("send").disabled = true;
  lastStatus = "sending"; render();
  try {
    const response = await chrome.runtime.sendMessage({ type: "manualDownload", url: $("url").value.trim() });
    lastStatus = response?.ok === true ? "accepted" : "rejected";
    if (response?.ok) $("url").value = "";
  } catch { lastStatus = "rejected"; }
  $("send").disabled = false;
  render();
});
chrome.storage.onChanged.addListener((changes, area) => {
  if (area === "local" && changes.lastStatus) { lastStatus = changes.lastStatus.newValue; render(); }
});
init().catch(() => { lastStatus = "rejected"; render(); });
