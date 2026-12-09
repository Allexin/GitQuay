import "@testing-library/jest-dom/vitest";
import { configure } from "@testing-library/react";

// Allow React.lazy view chunks (e.g. BranchesView + Task Tracker subcomponents) enough headroom
// to resolve under parallel Vitest execution without tripping Testing Library's 1000ms default.
configure({ asyncUtilTimeout: 5000 });
