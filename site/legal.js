// 隐私政策和服务条款页的语言切换（与首页共用 localStorage 里的选择）。
(function () {
  "use strict";
  var root = document.documentElement;
  var titles = {
    zh: document.title,
    en: /隐私/.test(document.title) ? "Privacy Policy · Ferry" : "Terms of Service · Ferry"
  };
  function apply(lang) {
    root.className = "lang-" + lang;
    root.lang = lang === "zh" ? "zh-CN" : "en";
    document.title = titles[lang];
  }
  apply(root.classList.contains("lang-en") ? "en" : "zh");
  document.querySelector(".lang-toggle").addEventListener("click", function () {
    var next = root.classList.contains("lang-en") ? "zh" : "en";
    apply(next);
    try { localStorage.setItem("ferry-lang", next); } catch (e) {}
  });
})();
