import React from "react";
import ReactDOM from "react-dom/client";
import App from "./App";
import "./styles.css";

// Disable browser/WebView2 right-click context menu across the app UI,
// allowing it only inside text inputs, textareas, and editable fields.
window.addEventListener("contextmenu", (e) => {
  const el = e.target as HTMLElement | null;
  if (
    el &&
    (el.tagName === "INPUT" ||
      el.tagName === "TEXTAREA" ||
      el.isContentEditable ||
      Boolean(el.closest("input, textarea, [contenteditable='true']")))
  ) {
    return;
  }
  e.preventDefault();
});

ReactDOM.createRoot(document.getElementById("root")!).render(
  <React.StrictMode>
    <App />
  </React.StrictMode>
);
