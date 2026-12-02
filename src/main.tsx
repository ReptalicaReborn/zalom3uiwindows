import { render } from "preact";
import "./theme/m3e.css";
import { App } from "./App";

const root = document.getElementById("app");
if (root) {
  render(<App />, root);
}
