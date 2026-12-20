import { build } from "vite";
import { PROVIDER_MARKS } from "../src/assets/providerMarks.ts";
import { mkdirSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";

const outDir = resolve("target/tablet");
await build({
  configFile: false, publicDir: false, resolve: { alias: { "@": resolve("src") } },
  build: { ssr: "android-widget/publish.mjs", outDir, emptyOutDir: false, target: "node22",
    rolldownOptions: { output: { entryFileNames: "publish.mjs" } } }
});
mkdirSync(outDir + "/res/drawable", { recursive: true });
for (const brand of ["claude", "openai"]) {
  const { box: [x, y, w, h], paths } = PROVIDER_MARKS[brand];
  const color = brand === "claude" ? "#FF996F" : "#5BE2BE";
  const art = paths.map(p => `<path android:fillColor="${color}" android:fillType="${p.evenOdd ? "evenOdd" : "nonZero"}" android:pathData="${p.d}"/>`).join("");
  writeFileSync(outDir + "/res/drawable/" + brand + ".xml", `<vector xmlns:android="http://schemas.android.com/apk/res/android" android:width="24dp" android:height="24dp" android:viewportWidth="${w}" android:viewportHeight="${h}"><group android:translateX="${-x}" android:translateY="${-y}">${art}</group></vector>`);
}
