// CesiumJS resolves its workers/assets relative to this (copied to dist/cesium by Vite)
(window as any).CESIUM_BASE_URL = "/cesium/";
import { mount } from "svelte";
import "./app.css";
import App from "./App.svelte";
import { hookClientErrors } from "./lib/api/client";

hookClientErrors();
const app = mount(App, { target: document.getElementById("app")! });
export default app;
