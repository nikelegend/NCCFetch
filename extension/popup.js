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
  "zh-CN": {
    intro:"将直接下载链接发送到电脑上的 Rust 应用程序。",
    urlLabel:"下载链接", send:"使用 NCCFetch 下载", autoLabel:"自动接管下载",
    notice:"默认关闭。仅支持直接 HTTP(S) 文件。需要登录或浏览器会话的链接可能无法下载。",
    accepted:"NCCFetch 已接收请求。请在应用中查看进度。",
    rejected:"发送失败。请检查本地主机注册或使用浏览器下载。",
    cancelFailed:"请求已接收，但无法取消浏览器下载。请检查下载列表，避免重复下载。",
    resumeFailed:"接管失败。请在浏览器中手动恢复下载。",
    sending:"发送中…"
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
  lang = data.language in words ? data.language : "vi";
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
