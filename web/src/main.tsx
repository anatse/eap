import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { BrowserRouter } from "react-router";
import "./index.css";
import "./i18n";
import App from "./App.tsx";
import { loadRuntimeConfig } from "./config";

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
