import type * as HappyDom from "happy-dom" with { "resolution-mode": "import" };

const { Window }: typeof HappyDom = require("happy-dom");
export const page = new Window({ url: "http://localhost/" });
Object.assign(globalThis, { window: page, document: page.document, IS_REACT_ACT_ENVIRONMENT: true });
