try {
  var t = localStorage.getItem("rrouter:theme") === "dark" ? "dark" : "light";
  document.documentElement.dataset.theme = t;
  document.documentElement.classList.toggle("dark", t === "dark");
} catch (e) {
  document.documentElement.dataset.theme = "light";
}
