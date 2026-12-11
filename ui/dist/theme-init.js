try {
  var root = document.documentElement;
  var mode = localStorage.getItem("rrouter:theme") === "dark" ? "dark" : "light";
  root.dataset.theme = mode;
  root.classList.toggle("dark", mode === "dark");

  var palette = localStorage.getItem("rrouter:palette");
  var palettes = ["alabaster", "nordic", "matcha", "tokyo", "rose", "amber"];
  root.dataset.palette = palettes.indexOf(palette) >= 0 ? palette : "alabaster";

  var density = localStorage.getItem("rrouter:density") === "compact" ? "compact" : "comfortable";
  root.dataset.density = density;

  var corners = localStorage.getItem("rrouter:corners");
  var cornerStyles = ["crisp", "bento", "soft"];
  root.dataset.corners = cornerStyles.indexOf(corners) >= 0 ? corners : "bento";
} catch (e) {
  document.documentElement.dataset.theme = "light";
  document.documentElement.dataset.palette = "alabaster";
  document.documentElement.dataset.density = "comfortable";
  document.documentElement.dataset.corners = "bento";
}
