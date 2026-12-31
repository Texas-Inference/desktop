import "@testing-library/jest-dom/vitest";
import { cleanup } from "@testing-library/react";
import { afterEach } from "vitest";
import { resetStores } from "../src/stores/reset";

afterEach(() => {
  cleanup();
  resetStores();
});
