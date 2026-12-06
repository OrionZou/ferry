// Ferry 发布页的交互：语言切换、从 GitHub 取最新稳定版、按系统推荐安装包、终端演示。
(function () {
  "use strict";

  var REPO = "OrionZou/ferry";
  var root = document.documentElement;
  var lang = function () { return root.classList.contains("lang-en") ? "en" : "zh"; };

  // ---------- 语言 ----------
  document.querySelector(".lang-toggle").addEventListener("click", function () {
    var next = lang() === "zh" ? "en" : "zh";
    root.className = "lang-" + next;
    root.lang = next === "zh" ? "zh-CN" : "en";
    document.title = next === "zh" ? "Ferry（渡）· 不怕断线的终端" : "Ferry · The terminal that survives the crossing";
    try { localStorage.setItem("ferry-lang", next); } catch (e) {}
    demo.restart();
  });
  if (lang() === "en") document.title = "Ferry · The terminal that survives the crossing";

  // ---------- 推荐哪个安装包 ----------
  function detectOs() {
    var ua = navigator.userAgent || "";
    var platform = (navigator.userAgentData && navigator.userAgentData.platform) || navigator.platform || "";
    if (/iPhone|iPad|iPod|Android/i.test(ua)) return null;
    if (/Mac/i.test(platform) || /Mac OS X/.test(ua)) return "mac";
    if (/Win/i.test(platform) || /Windows/.test(ua)) return "windows";
    if (/Linux|X11/i.test(platform) || /Linux/.test(ua)) return "linux";
    return null;
  }
  var os = detectOs();
  var cards = document.querySelectorAll(".dl");
  var recCard = os && document.querySelector('.dl[data-os="' + os + '"]');
  if (recCard) recCard.classList.add("is-rec");

  var primary = document.querySelector(".js-primary-download");
  var primaryLabel = document.querySelector(".js-primary-label");
  var osName = { mac: "macOS", windows: "Windows", linux: "Linux" };
  if (os) {
    primaryLabel.innerHTML =
      '<span lang="zh">下载 ' + osName[os] + ' 版</span><span lang="en">Download for ' + osName[os] + "</span>";
  } else {
    primary.setAttribute("href", "#download");
  }

  // ---------- 最新稳定版 ----------
  // GitHub 的 releases/latest 只返回非 prerelease 的发布，和 Ferry 自动更新用的是同一个来源。
  var patterns = {
    dmg: /-arm64\.dmg$/,
    exe: /-x64-Setup\.exe$/,
    deb: /_amd64\.deb$/,
    appimage: /\.AppImage$/,
    sums: /^SHA256SUMS/
  };
  function mb(bytes) { return (bytes / 1048576).toFixed(0) + " MB"; }

  // 两个来源：网站自带的 latest.json（部署时生成，发布稳定版后自动重新部署，访客总能取到），
  // 和 GitHub 的实时接口（匿名每小时 60 次、有的网络连不上）。先用前者马上填好，后者成功就以它为准。
  var shown = null;
  function getJson(url, opts) {
    return fetch(url, opts).then(function (r) { if (!r.ok) throw new Error(r.status); return r.json(); });
  }
  getJson("latest.json", { cache: "no-cache" })
    .then(function (rel) { if (!shown) apply(rel); })
    .catch(function () {});
  getJson("https://api.github.com/repos/" + REPO + "/releases/latest", { headers: { Accept: "application/vnd.github+json" } })
    .then(apply)
    .catch(function () {
      // 两个都拿不到时，链接保持指向 Releases 页面上的最新稳定版。
    });

  function apply(rel) {
    if (!rel || !rel.tag_name || rel.tag_name === shown) return;
    shown = rel.tag_name;
    var assets = rel.assets || [];
    var find = function (key) {
      for (var i = 0; i < assets.length; i++) if (patterns[key].test(assets[i].name)) return assets[i];
      return null;
    };
    document.querySelectorAll(".js-version").forEach(function (el) { el.textContent = rel.tag_name; });
    if (rel.published_at) {
      var d = new Date(rel.published_at);
      document.querySelector(".js-date").textContent = "· " + d.toISOString().slice(0, 10);
    }
    cards.forEach(function (card) {
      var a = find(card.getAttribute("data-asset"));
      if (!a) return;
      card.href = a.browser_download_url;
      card.querySelector(".js-size").textContent = a.name + " · " + mb(a.size);
      card.title = a.name;
    });
    var sums = find("sums");
    if (sums) document.querySelector(".js-sums").href = sums.browser_download_url;
    if (recCard && recCard.href.indexOf("/releases/download/") !== -1) primary.href = recCard.href;
  }

  // ---------- 终端演示 ----------
  // 一段脚本：编译跑到一半，网络断了，换了网络，会话自己续上。
  var term = document.querySelector(".js-term");
  var net = document.querySelector(".js-net");
  var netLabel = document.querySelector(".js-net-label");

  function script() {
    var zh = lang() === "zh";
    return [
      { t: '<span class="p">❯</span> ', d: 300 },
      { type: "cargo build --release", d: 700 },
      { t: "\n", d: 200 },
      { t: '   <span class="ok">Compiling</span> tokio v1.47.1\n', d: 260 },
      { t: '   <span class="ok">Compiling</span> russh v0.54.0\n', d: 260 },
      { t: '   <span class="ok">Compiling</span> ferry_remote v0.5.10\n', d: 600 },
      { net: "down", label: zh ? "已断开" : "offline" },
      { t: '<span class="err">' + (zh ? "── 网络断开：Wi-Fi 已关闭 ──" : "── network lost: Wi-Fi turned off ──") + "</span>\n", d: 1300 },
      { net: "wait", label: zh ? "重连中" : "reconnecting" },
      { t: '<span class="warn">' + (zh ? "── 切换到手机热点，正在续接… ──" : "── switched to a hotspot, resuming… ──") + "</span>\n", d: 900 },
      { net: "ok", label: "Ferry Remote" },
      { t: '<span class="dim">' + (zh ? "── 0.16 秒后续上，没有丢失输出 ──" : "── resumed in 0.16 s, no output lost ──") + "</span>\n", d: 400 },
      { t: '   <span class="ok">Compiling</span> session_relay v0.1.0\n', d: 260 },
      { t: '   <span class="ok">Compiling</span> ferry v0.1.0\n', d: 900 },
      { t: '    <span class="ok">Finished</span> `release` profile [optimized] target(s) in 3m 41s\n', d: 400 },
      { t: '<span class="p">❯</span> ', d: 0 },
      { cursor: true, d: 4200 }
    ];
  }

  var demo = (function () {
    var timer = null;
    var html = "";
    var running = false;
    function setNet(state, label) {
      net.classList.remove("down", "wait");
      if (state !== "ok") net.classList.add(state);
      netLabel.textContent = label;
    }
    function run() {
      var steps = script();
      var i = 0;
      html = "";
      setNet("ok", "Ferry Remote");
      term.innerHTML = "";
      function next() {
        if (i >= steps.length) { timer = setTimeout(run, 600); return; }
        var s = steps[i++];
        if (s.net) { setNet(s.net, s.label); next(); return; }
        if (s.cursor) { term.innerHTML = html + '<span class="cur"> </span>'; timer = setTimeout(next, s.d); return; }
        if (s.type) {
          var k = 0;
          (function typeChar() {
            if (k <= s.type.length) {
              term.innerHTML = html + s.type.slice(0, k) + '<span class="cur"> </span>';
              k++;
              timer = setTimeout(typeChar, 45 + Math.random() * 50);
            } else {
              html += s.type;
              timer = setTimeout(next, s.d);
            }
          })();
          return;
        }
        html += s.t;
        term.innerHTML = html;
        timer = setTimeout(next, s.d);
      }
      next();
    }
    return {
      start: function () { if (!running) { running = true; run(); } },
      restart: function () { if (running) { clearTimeout(timer); run(); } }
    };
  })();

  var reduced = window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  if (reduced) {
    // 不播动画时直接给出最终画面。
    var final = "";
    script().forEach(function (s) { if (s.t) final += s.t; if (s.type) final += s.type; });
    term.innerHTML = final;
  } else if ("IntersectionObserver" in window) {
    new IntersectionObserver(function (entries, obs) {
      if (entries[0].isIntersecting) { demo.start(); obs.disconnect(); }
    }, { threshold: 0.3 }).observe(term);
  } else {
    demo.start();
  }

  // ---------- 产品图 → 演示视频 ----------
  var player = document.querySelector(".js-player");
  var video = document.querySelector(".js-video");
  document.querySelector(".js-play").addEventListener("click", function () {
    if (typeof player.showModal !== "function") { window.open(video.getAttribute("src"), "_blank"); return; }
    player.showModal();
    video.currentTime = 0;
    var p = video.play();
    if (p && p.catch) p.catch(function () {});
  });
  document.querySelector(".js-player-close").addEventListener("click", function () { player.close(); });
  // 点视频外面的暗处也关掉。
  player.addEventListener("click", function (e) { if (e.target === player) player.close(); });
  player.addEventListener("close", function () { video.pause(); });

  // ---------- 滚动浮现 ----------
  var revealEls = document.querySelectorAll(".demo, .features, .weaknet, .download");
  if (!reduced && "IntersectionObserver" in window) {
    var io = new IntersectionObserver(function (entries) {
      entries.forEach(function (e) { if (e.isIntersecting) { e.target.classList.add("in"); io.unobserve(e.target); } });
    }, { threshold: 0.08 });
    revealEls.forEach(function (el) { el.classList.add("reveal"); io.observe(el); });
  }
})();
