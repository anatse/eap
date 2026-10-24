import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { BrowserRouter } from "react-router";
import "./index.css";
import "./i18n";
import App from "./App.tsx";
import { loadRuntimeConfig } from "./config";

// The approved "AEP" design is a dark, deep-navy interface, so dark is
// the app's default theme. Nothing reads/writes this class yet (no
// toggle exists) -- a real theme switch is a follow-up, and flipping it
// off must keep working: the light palette in `index.css` is untouched.
document.documentElement.classList.add("dark");

// Real Docker Hub feedback (`config.ts`'s own doc has the full "why"):
// the packaged image's runtime config, if any, must land before the
// app's first render -- every real config consumer reads it lazily at
// call time, but the app itself renders immediately otherwise, and a
// user could act (e.g. click "Sign in") before the override arrives.
void loadRuntimeConfig().then(() => {
  createRoot(document.getElementById("root")!).render(
    <StrictMode>
      <BrowserRouter>
        <App />
      </BrowserRouter>
    </StrictMode>,
  );
});
