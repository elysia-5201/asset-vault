/**
 * v0.7.0 结构验收夹具生成器（task-40 / verifier）
 *
 * 用法：
 *   node test/fixtures/structure/generate.mjs            # 生成到 test/fixtures/structure/out/
 *   node test/fixtures/structure/generate.mjs <outDir>
 *   import { generateFixtures } from ".../generate.mjs"  # 验收脚本调用（生成到临时目录）
 *
 * 设计：真实 zip / tar.gz（unitypackage），不 mock；每个 .unitypackage 含 <guid>/pathname、
 * <guid>/asset、<guid>/asset.meta（YAML，含 guid + pathname）与可选 preview.png。
 * 生成是确定性的（固定 mtime、内容由路径 md5 派生），可重复执行。
 */
import { mkdirSync, readdirSync, statSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { createHash } from "node:crypto";
import { buildTarGz, buildZip } from "../../../packages/core/test/content/fixtures.ts";

export function fixtureDir() {
  return resolve(dirname(fileURLToPath(import.meta.url)), "out");
}

/**
 * 生成 A/B/C/D/E 夹具到 outDir（默认 test/fixtures/structure/out/）。
 * 返回 [{name,path,size}]。
 */
export async function generateFixtures(outDir = fixtureDir()) {
  mkdirSync(outDir, { recursive: true });
  const guid = path => createHash("md5").update(path, "utf8").digest("hex");
  const upkg = (paths, preview = false) => {
    const entries = [];
    for (const path of paths) {
      const id = guid(path), prefix = id + "/";
      entries.push({ name: prefix + "pathname", data: Buffer.from(path) });
      entries.push({ name: prefix + "asset", data: Buffer.from(path + " fixture content") });
      entries.push({ name: prefix + "asset.meta", data: Buffer.from(["fileFormatVersion: 2", "guid: " + id, "pathname: " + path, ""].join("\n")) });
      if (preview) entries.push({ name: prefix + "preview.png", data: Buffer.concat([Buffer.from([0x89,0x50,0x4e,0x47,0x0d,0x0a,0x1a,0x0a]), Buffer.alloc(16)]) });
    }
    return buildTarGz(entries);
  };
  const zip = entries => buildZip(entries.map(([name, data]) => ({ name, data, method: "deflate" })));
  const write = (name, data) => writeFileSync(join(outDir, name), data);
  const manuka = "Assets/Manuka/Manuka_body.fbx", material = "Assets/Manuka/Manuka_body_MAT.mat";
  const texture = "Assets/Manuka/Manuka_TEX.png", kikyo = "Assets/Kikyo/Kikyo_body.fbx";
  const mixed = upkg([manuka, kikyo], true);
  write("A_multi_container.zip", zip([
    ["MANUKA_clothing/MANUKA.unitypackage", upkg([manuka])],
    ["MANUKA_materials/MANUKA_mat.unitypackage", upkg([material])],
    ["OTHER_AVATAR/Kikyo.unitypackage", upkg([kikyo])], ["\u8bf4\u660e.pdf", Buffer.from("%PDF-1.4\n% fixture doc\n")],
  ]));
  write("B_mixed.unitypackage", mixed);
  write("C_container_mixed.zip", zip([["packages/B_mixed.unitypackage", mixed]]));
  write("D_companion.zip", zip([
    ["MANUKA_model/MANUKA_model.unitypackage", upkg([manuka])],
    ["MANUKA_material/MANUKA_material.unitypackage", upkg([material])],
    ["MANUKA_texture/MANUKA_texture.unitypackage", upkg([texture])],
  ]));
  write("E1_corrupt.zip", Buffer.concat([Buffer.from([0x50,0x4b,0x03,0x04]), Buffer.alloc(100), Buffer.from("this is not a zip file")]));
  const truncated = upkg([manuka, kikyo]);
  write("E2_truncated.unitypackage", truncated.subarray(0, Math.max(64, Math.floor(truncated.length * 0.6))));
  const overLimit = Array.from({ length: 60 }, (_, i) => ["files/f" + String(i).padStart(3,"0") + ".txt", Buffer.alloc(8, 0x78)]);
  overLimit.push(["huge.bin", Buffer.alloc(2048, 0x79)]);
  write("E3_overlimit.zip", zip(overLimit));
  write("E4_zipslip.zip", zip([["../../../evil.unitypackage", upkg([manuka])], ["ok/readme.txt", Buffer.from("hello")]]));
  const inner = zip([["deep/inner.unitypackage", upkg([manuka])]]), middle = zip([["inner.zip", inner]]);
  write("E5_nested3.zip", zip([["layer1/middle.zip", middle]]));
  const l4 = zip([["deep/pkg.unitypackage", upkg([manuka])]]), l3 = zip([["L4/deep.zip", l4]]);
  const l2 = zip([["L3/c.zip", l3]]), l1 = zip([["L2/b.zip", l2]]);
  write("E5_depth4.zip", zip([["L1/a.zip", l1]]));
  return readdirSync(outDir).filter(n => !n.startsWith(".")).sort().map(name => {
    const path = join(outDir, name); return { name, path, size: statSync(path).size };
  });
}

if (process.argv[1] && import.meta.url === pathToFileURL(resolve(process.argv[1])).href) {
  const dir = process.argv[2] ? resolve(process.argv[2]) : fixtureDir();
  generateFixtures(dir).then((list) => {
    for (const f of list) console.log(f.size.toString().padStart(8) + "  " + f.name);
  }).catch((e) => { console.error(String(e)); process.exit(1); });
}
