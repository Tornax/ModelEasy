// Carga archivos .glb con GLTFLoader de three.js, como una página web, y los
// reproduce con AnimationMixer.
// Uso: node three.mjs <carpeta de los motores> < peticion.json
// La petición es [{file, samples: [[animación, t]...]}]. Escribe en stdout un
// JSON por archivo con lo que ve el motor: avisos de la carga, caja en
// reposo y en cada muestra (mallas con skin, formas clave e instancias, sin
// las piezas de colisión ni los LOD que no son el primero), animaciones,
// cámaras, luces, formas clave, colisiones, instancias y materiales.
import { readFileSync } from "node:fs";
import { resolveObjectURL } from "node:buffer";
import { join } from "node:path";
import { pathToFileURL } from "node:url";

const dir = process.argv[2];
const module = (p) => import(pathToFileURL(join(dir, "node_modules/three", p)).href);
const THREE = await module("build/three.module.js");
const { GLTFLoader } = await module("examples/jsm/loaders/GLTFLoader.js");

// Lo que falta en Node para las texturas de un .glb: `self`, `fetch` de URL
// blob: e imágenes (solo hace falta su tamaño, que está en la cabecera PNG).
globalThis.self = globalThis;
const realFetch = globalThis.fetch;
globalThis.fetch = async (url, options) => {
    if (typeof url === "string" && url.startsWith("blob:")) {
        return new Response(resolveObjectURL(url));
    }
    return realFetch(url, options);
};
globalThis.createImageBitmap = async (blob) => {
    const head = new DataView(await blob.slice(0, 24).arrayBuffer());
    const png = head.byteLength >= 24 && head.getUint32(0) === 0x89504e47;
    if (!png) throw new Error("imagen que no es PNG");
    return { width: head.getUint32(16), height: head.getUint32(20), close() {} };
};

const warnings = [];
console.warn = (...args) => warnings.push(args.join(" "));

async function load(file) {
    const bytes = readFileSync(file);
    const buffer = bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength);
    return new GLTFLoader().parseAsync(buffer, "");
}

const skipped = (o) => o.userData?.collision !== undefined || /_LOD[1-9]\d*$/.test(o.name);

function bbox(root) {
    root.updateMatrixWorld(true);
    const box = new THREE.Box3();
    const v = new THREE.Vector3();
    const walk = (o) => {
        if (skipped(o)) return;
        if (o.isMesh) {
            const count = o.geometry.attributes.position.count;
            // Las copias de EXT_mesh_gpu_instancing, cada una con su matriz.
            const copies = o.isInstancedMesh ? o.count : 1;
            const m = new THREE.Matrix4();
            for (let k = 0; k < copies; k++) {
                if (o.isInstancedMesh) o.getMatrixAt(k, m);
                for (let i = 0; i < count; i++) {
                    o.getVertexPosition(i, v);
                    if (o.isInstancedMesh) v.applyMatrix4(m);
                    box.expandByPoint(v.applyMatrix4(o.matrixWorld));
                }
            }
        }
        o.children.forEach(walk);
    };
    walk(root);
    return box.isEmpty() ? null : { lo: box.min.toArray(), hi: box.max.toArray() };
}

function describe(gltf) {
    const d = { cameras: 0, lights: 0, collisions: [], morphs: [], skins: 0, instances: 0, materials: {} };
    // Una malla de varios materiales llega como un grupo (el nodo) con una
    // malla por primitiva: se cuentan los nodos con skin.
    const skinned = new Set();
    const instanced = new Map();
    const nodeOf = (o) => (gltf.parser.associations.get(o)?.nodes !== undefined ? o : o.parent);
    gltf.scene.traverse((o) => {
        if (o.isCamera) d.cameras++;
        if (o.isLight && !o.isAmbientLight) d.lights++;
        if (o.userData?.collision !== undefined) d.collisions.push(o.userData.collision);
        if (o.isSkinnedMesh) skinned.add(nodeOf(o));
        if (o.isInstancedMesh) instanced.set(nodeOf(o), o.count);
        if (o.isMesh) {
            for (const name of Object.keys(o.morphTargetDictionary ?? {})) {
                if (!d.morphs.includes(name)) d.morphs.push(name);
            }
            for (const m of [o.material].flat()) {
                d.materials[m.name] = {
                    type: m.type,
                    transmission: m.transmission ?? 0,
                    ior: m.ior ?? 1.5,
                    thickness: m.thickness ?? 0,
                    transparent: m.transparent,
                    opacity: m.opacity,
                    maps: ["map", "normalMap", "roughnessMap", "metalnessMap", "aoMap", "emissiveMap"].filter((k) => m[k]),
                };
            }
        }
    });
    d.skins = skinned.size;
    d.instances = [...instanced.values()].reduce((a, b) => a + b, 0);
    d.animations = gltf.animations.map((a) => ({ name: a.name, duration: a.duration, tracks: a.tracks.length }));
    return d;
}

const request = JSON.parse(readFileSync(0, "utf8"));
const out = [];
for (const { file, samples } of request) {
    warnings.length = 0;
    const r = { file };
    try {
        const gltf = await load(file);
        Object.assign(r, describe(gltf));
        r.rest = bbox(gltf.scene);
        r.poses = [];
        for (const [name, t] of samples) {
            // Cada muestra parte de una carga nueva: así ninguna pista de otra
            // animación deja nodos movidos.
            const fresh = await load(file);
            const clip = fresh.animations.find((a) => a.name === name);
            if (!clip) {
                r.poses.push({ anim: name, t, missing: true });
                continue;
            }
            const mixer = new THREE.AnimationMixer(fresh.scene);
            const action = mixer.clipAction(clip);
            action.setLoop(THREE.LoopOnce);
            action.clampWhenFinished = true;
            action.play();
            mixer.setTime(t);
            r.poses.push({ anim: name, t, box: bbox(fresh.scene) });
        }
    } catch (e) {
        r.error = String(e?.stack ?? e);
    }
    r.warnings = [...warnings];
    out.push(r);
}
process.stdout.write(JSON.stringify(out));
