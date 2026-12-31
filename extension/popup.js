const words = {
  vi: {
    intro:"Gửi liên kết tải trực tiếp tới ứng dụng Rust trên máy.",
    urlLabel:"Liên kết tải", send:"Tải với NCCFetch", autoLabel:"Tự động bắt tải xuống",
    notice:"Tắt mặc định. Chỉ dùng với tệp HTTP(S) trực tiếp. Liên kết cần đăng nhập hoặc phiên trình duyệt có thể không tải được.",
    accepted:"NCCFetch đã lưu tác vụ. Kiểm tra tiến trình trong ứng dụng.",
    rejected:"NCCFetch chưa xác nhận tác vụ. Tiếp tục tải bằng trình duyệt.",
    uncertain:"Không nhận được xác nhận đúng hạn. Hãy kiểm tra NCCFetch và trình duyệt trước khi thử lại để tránh tải trùng.",
    cancelFailed:"NCCFetch đã nhận yêu cầu nhưng bản tải trình duyệt có thể vẫn tồn tại hoặc đã hoàn tất. Kiểm tra để tránh trùng.",
    resumeFailed:"Không giao được cho NCCFetch. Hãy tiếp tục tải thủ công trong trình duyệt.",
    scan:"Tìm tệp trên tab này", linksHelp:"Chọn liên kết trực tiếp muốn gửi (tối đa 50).", sendSelected:"Tải các mục đã chọn", noLinks:"Không tìm thấy liên kết tệp trực tiếp.", scanFailed:"Không thể đọc tab này.", sending:"Đang gửi…"
  },
  en: {
    intro:"Send direct links to your desktop download manager.",
    urlLabel:"Download URL", send:"Download with NCCFetch", autoLabel:"Capture browser downloads",
    notice:"Off by default. Direct HTTP(S) files only. Links requiring a sign-in or browser session may not work.",
    accepted:"Download queued. Check your progress in NCCFetch.",
    rejected:"NCCFetch did not confirm the task. Continue the browser download.",
    uncertain:"Confirmation timed out or was lost. Check NCCFetch and the browser before retrying to avoid duplicate downloads.",
    cancelFailed:"NCCFetch accepted the link but the browser download may still exist or be complete. Check for duplicates.",
    resumeFailed:"Handoff failed. Resume the download in your browser.",
    scan:"Find files on this tab", linksHelp:"Choose direct file links to send (max 50).", sendSelected:"Download selected", noLinks:"No direct file links found.", scanFailed:"Cannot read this tab.", sending:"Sending…"
  }
};
const $ = id => document.getElementById(id);
let lang = "vi", lastStatus = "";
function sendManual(url) {
  return new Promise(resolve => {
    let settled = false;
    const finish = result => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      resolve(result);
    };
    // Backup deadline if the browser worker stops responding.
    const timer = setTimeout(() => finish({ok:false,status:"uncertain"}), 15000);
    try {
      Promise.resolve(chrome.runtime.sendMessage({type:"manualDownload",url})).then(
        r => finish(r?.ok ? {ok:true,status:"accepted"} : {ok:false,status:r?.status === "rejected" ? "rejected" : "uncertain"}),
        () => finish({ok:false,status:"uncertain"})
      );
    } catch { finish({ok:false,status:"uncertain"}); }
  });
}

function render() {
  const dict = words[lang];
  document.documentElement.lang = lang;
  $("language").value = lang;
  for (const name of ["intro","urlLabel","send","autoLabel","notice","scan","linksHelp","sendSelected"]) $(name).textContent = dict[name];
  $("status").textContent = dict[lastStatus] || "";
  $("status").dataset.error = String(["rejected","uncertain","cancelFailed","resumeFailed"].includes(lastStatus));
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
    const response = await sendManual($("url").value.trim());
    lastStatus = response.status;
    if (response?.ok) $("url").value = "";
  } catch { lastStatus = "uncertain"; }
  $("send").disabled = false;
  render();
});
chrome.storage.onChanged.addListener((changes, area) => {
  if (area === "local" && changes.lastStatus) { lastStatus = changes.lastStatus.newValue; render(); }
});
init().catch(() => { lastStatus = "rejected"; render(); });

$("scan").addEventListener("click", async () => {
  $("scan").disabled=true; $("linkList").replaceChildren();
  try {
    const [tab]=await chrome.tabs.query({active:true,currentWindow:true});
    if(!tab?.id || tab.incognito) throw Error("Not a regular tab");
    const [result]=await chrome.scripting.executeScript({target:{tabId:tab.id},func:()=>{
      const out=new Set();
      const ext=/\.(zip|rar|7z|tar|gz|pdf|docx?|xlsx?|pptx?|csv|epub|png|jpe?g|webp|gif|mp4|webm|mkv|mp3|wav|flac|exe|msi|iso|apk)$/i;
      for(const el of document.querySelectorAll("a[href]")){
        try {const u=new URL(el.href);if(["http:","https:"].includes(u.protocol)&&!u.username&&!u.password&&(el.hasAttribute("download")||ext.test(u.pathname))&&u.href.length<=16384)out.add(u.href);}catch{}
        if(out.size>=50)break;
      }
      return [...out];
    }});
    const urls=Array.isArray(result?.result)?result.result:[];
    $("links").hidden=urls.length===0;
    for(const url of urls){
      const label=document.createElement("label");label.className="directLink";
      const input=document.createElement("input");input.type="checkbox";input.value=url;
      const span=document.createElement("span");let name=new URL(url).pathname.split("/").pop();try{name=decodeURIComponent(name);}catch{}span.textContent=name||new URL(url).hostname;
      label.append(input,span);$("linkList").append(label);
    }
    if(!urls.length){lastStatus="noLinks";render();}
  }catch{lastStatus="scanFailed";render();}finally{$("scan").disabled=false;}
});
$("sendSelected").addEventListener("click", async () => {
  const selected=[...$("linkList").querySelectorAll("input:checked")];
  if (!selected.length) return;
  $("sendSelected").disabled=true; let ok=0, uncertain=false;
  for(const input of selected){
    const r=await sendManual(input.value);
    if(r.ok){ok++;input.checked=false;input.disabled=true;}
    if(r.status==="uncertain"){uncertain=true;break;}
  }
  lastStatus=uncertain?"uncertain":ok===selected.length?"accepted":"rejected";render();
  $("sendSelected").disabled=false;
});
