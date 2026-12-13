#!/usr/bin/env node
/**
 * Zero-dependency Skyrim SE Full-World + DLC NPC, 32-Settlement & 13-Birthsign Extractor (M10-2, journal#228).
 *
 * Reads:
 *   1. Skyrim - Interface.bsa (SSE BSA v105 + LZ4 Frame decompressor) ->
 *      skyrim_english.strings, dawnguard_english.strings, hearthfires_english.strings, dragonborn_english.strings
 *   2. Skyrim.esm (0x00), Dawnguard.esm (0x02), HearthFires.esm (0x03), Dragonborn.esm (0x04)
 *
 * Merges all named Quest (ACBS.Unique) & Non-Quest NPCs across all 32 Skyrim + Dawnguard + Solstheim
 * settlements with lore-fitting Birthsigns into worlds/skyrim/world_pack.json (100% idempotent).
 */

import fs from "node:fs";
import path from "node:path";
import zlib from "node:zlib";

const DEFAULT_DATA_DIR =
  process.env.SKYRIM_DATA_DIR ||
  "C:\\Program Files (x86)\\Steam\\steamapps\\common\\Skyrim Special Edition\\Data";
const WORLD_PACK_PATH = path.resolve(process.cwd(), "worlds/skyrim/world_pack.json");

const MASTERS = [
  { file: "Skyrim.esm", strings: "strings\\skyrim_english.strings", prefix: 0x00, source: "skyrim" },
  { file: "Dawnguard.esm", strings: "strings\\dawnguard_english.strings", prefix: 0x02, source: "dawnguard" },
  { file: "HearthFires.esm", strings: "strings\\hearthfires_english.strings", prefix: 0x03, source: "hearthfires" },
  { file: "Dragonborn.esm", strings: "strings\\dragonborn_english.strings", prefix: 0x04, source: "dragonborn" },
];

// --- Minimal LZ4 Block & Frame Decompressor (SSE BSA v105) ---
function lz4DecompressBlock(src, start, end, out) {
  let ip = start;
  let op = 0;
  while (ip < end) {
    const token = src[ip++];
    let literalLen = token >>> 4;
    if (literalLen === 15) {
      let b;
      do {
        b = src[ip++];
        literalLen += b;
      } while (b === 255);
    }
    if (literalLen > 0) {
      src.copy(out, op, ip, ip + literalLen);
      ip += literalLen;
      op += literalLen;
    }
    if (ip >= end) break;
    const offset = src[ip] | (src[ip + 1] << 8);
    ip += 2;
    if (offset === 0) throw new Error("Invalid LZ4 offset 0");
    let matchLen = (token & 0x0f) + 4;
    if ((token & 0x0f) === 15) {
      let b;
      do {
        b = src[ip++];
        matchLen += b;
      } while (b === 255);
    }
    let ref = op - offset;
    for (let i = 0; i < matchLen; i++) {
      out[op++] = out[ref++];
    }
  }
  return op;
}

function lz4DecompressFrame(buf, expectedSize) {
  let pos = 0;
  const magic = buf.readUInt32LE(pos);
  if (magic !== 0x184d2204) {
    const out = Buffer.allocUnsafe(expectedSize);
    const written = lz4DecompressBlock(buf, 0, buf.length, out);
    return out.subarray(0, written);
  }
  pos += 4;
  const flg = buf[pos++];
  pos += 1; // bd
  const hasContentSize = (flg & 0x08) !== 0;
  const hasDictId = (flg & 0x01) !== 0;
  const hasBlockChecksum = (flg & 0x10) !== 0;
  let contentSize = expectedSize;
  if (hasContentSize) {
    contentSize = Number(buf.readBigUInt64LE(pos));
    pos += 8;
  }
  if (hasDictId) pos += 4;
  pos += 1; // header checksum

  const chunks = [];
  while (pos + 4 <= buf.length) {
    const blockSizeRaw = buf.readUInt32LE(pos);
    pos += 4;
    if (blockSizeRaw === 0) break;
    const isUncompressed = (blockSizeRaw & 0x80000000) !== 0;
    const blockSize = blockSizeRaw & 0x7fffffff;
    if (isUncompressed) {
      chunks.push(buf.subarray(pos, pos + blockSize));
      pos += blockSize;
    } else {
      const tmp = Buffer.allocUnsafe(Math.max(4 * 1024 * 1024, contentSize || 0));
      const written = lz4DecompressBlock(buf, pos, pos + blockSize, tmp);
      chunks.push(Buffer.from(tmp.subarray(0, written)));
      pos += blockSize;
    }
    if (hasBlockChecksum) pos += 4;
  }
  return Buffer.concat(chunks);
}

// --- SSE BSA v105 Reader ---
function readFilesFromBsa(bsaPath, targetPathsLower) {
  const wanted = new Set(targetPathsLower);
  const found = new Map();
  const fd = fs.openSync(bsaPath, "r");
  try {
    const hdr = Buffer.alloc(36);
    fs.readSync(fd, hdr, 0, 36, 0);
    if (hdr.subarray(0, 4).toString("ascii") !== "BSA\0") throw new Error(`Not a BSA: ${bsaPath}`);
    const version = hdr.readUInt32LE(4);
    const offset = hdr.readUInt32LE(8);
    const archiveFlags = hdr.readUInt32LE(12);
    const folderCount = hdr.readUInt32LE(16);
    const fileCount = hdr.readUInt32LE(20);
    const totalFolderNameLen = hdr.readUInt32LE(24);
    const totalFileNameLen = hdr.readUInt32LE(28);

    const includeDirNames = (archiveFlags & 0x1) !== 0;
    const defaultCompressed = (archiveFlags & 0x4) !== 0;
    const embedFileNames = (archiveFlags & 0x100) !== 0;

    const folderRecSize = version >= 105 ? 24 : 16;
    const folderRecBuf = Buffer.alloc(folderCount * folderRecSize);
    fs.readSync(fd, folderRecBuf, 0, folderRecBuf.length, offset);

    const folders = [];
    for (let i = 0; i < folderCount; i++) {
      const base = i * folderRecSize;
      const count = folderRecBuf.readUInt32LE(base + 8);
      folders.push({ count });
    }

    const fileRecordsStart = offset + folderCount * folderRecSize;
    const fileRecordsBlockLen =
      (includeDirNames ? folderCount + totalFolderNameLen : 0) + fileCount * 16;
    const fileNamesStart = fileRecordsStart + fileRecordsBlockLen;

    const fileNamesBuf = Buffer.alloc(totalFileNameLen);
    fs.readSync(fd, fileNamesBuf, 0, totalFileNameLen, fileNamesStart);
    const fileNames = [];
    let fnPos = 0;
    for (let i = 0; i < fileCount; i++) {
      const zero = fileNamesBuf.indexOf(0, fnPos);
      fileNames.push(fileNamesBuf.subarray(fnPos, zero).toString("latin1"));
      fnPos = zero + 1;
    }

    const fileRecBlockBuf = Buffer.alloc(fileRecordsBlockLen);
    fs.readSync(fd, fileRecBlockBuf, 0, fileRecordsBlockLen, fileRecordsStart);

    let rPos = 0;
    let fileIdx = 0;
    for (const folder of folders) {
      let folderName = "";
      if (includeDirNames) {
        const len = fileRecBlockBuf[rPos++];
        folderName = fileRecBlockBuf.subarray(rPos, rPos + len - 1).toString("latin1");
        rPos += len;
      }
      for (let j = 0; j < folder.count; j++) {
        const sizeRaw = fileRecBlockBuf.readUInt32LE(rPos + 8);
        const dataOffset = fileRecBlockBuf.readUInt32LE(rPos + 12);
        rPos += 16;
        const fname = fileNames[fileIdx++];
        const fullPath = `${folderName}\\${fname}`.toLowerCase();
        if (wanted.has(fullPath)) {
          const isCompressed = defaultCompressed !== ((sizeRaw & 0x40000000) !== 0);
          let size = sizeRaw & 0x3fffffff;
          let readPos = dataOffset;
          if (embedFileNames) {
            const lenBuf = Buffer.alloc(1);
            fs.readSync(fd, lenBuf, 0, 1, readPos);
            const nameLen = lenBuf[0];
            readPos += 1 + nameLen;
            size -= 1 + nameLen;
          }
          const raw = Buffer.alloc(size);
          fs.readSync(fd, raw, 0, size, readPos);
          if (!isCompressed) {
            found.set(fullPath, raw);
          } else {
            const uncompressedSize = raw.readUInt32LE(0);
            const payload = raw.subarray(4);
            found.set(
              fullPath,
              version >= 105 ? lz4DecompressFrame(payload, uncompressedSize) : zlib.inflateSync(payload)
            );
          }
        }
      }
    }
    return found;
  } finally {
    fs.closeSync(fd);
  }
}

function parseStringsFile(buf) {
  const count = buf.readUInt32LE(0);
  const dataStart = 8 + count * 8;
  const map = new Map();
  for (let i = 0; i < count; i++) {
    const id = buf.readUInt32LE(8 + i * 8);
    const relOff = buf.readUInt32LE(12 + i * 8);
    const absOff = dataStart + relOff;
    const end = buf.indexOf(0, absOff);
    const str = buf
      .subarray(absOff, end === -1 ? buf.length : end)
      .toString("utf8")
      .trim();
    map.set(id, str);
  }
  return map;
}

// --- ESM Parser (RACE, FACT, NPC_) ---
function parseSubrecords(buf) {
  const subs = [];
  let pos = 0;
  let nextSizeOverride = null;
  while (pos + 6 <= buf.length) {
    const type = buf.subarray(pos, pos + 4).toString("ascii");
    let size = buf.readUInt16LE(pos + 4);
    pos += 6;
    if (type === "XXXX") {
      nextSizeOverride = buf.readUInt32LE(pos);
      pos += size;
      continue;
    }
    if (nextSizeOverride !== null) {
      size = nextSizeOverride;
      nextSizeOverride = null;
    }
    if (pos + size > buf.length) break;
    subs.push({ type, data: buf.subarray(pos, pos + size) });
    pos += size;
  }
  return subs;
}

function parseEsmRecords(esmPath, targetTypes) {
  const buf = fs.readFileSync(esmPath);
  const results = new Map(targetTypes.map((t) => [t, []]));
  const tes4Type = buf.subarray(0, 4).toString("ascii");
  if (tes4Type !== "TES4") throw new Error(`Invalid ESM header in ${esmPath}: ${tes4Type}`);
  const tes4Size = buf.readUInt32LE(4);
  const tes4Flags = buf.readUInt32LE(8);
  const localized = (tes4Flags & 0x80) !== 0;
  const pos = 24 + tes4Size;

  function scanRange(start, end) {
    let p = start;
    while (p + 24 <= end) {
      const recType = buf.subarray(p, p + 4).toString("ascii");
      if (recType === "GRUP") {
        const groupSize = buf.readUInt32LE(p + 4);
        const label = buf.subarray(p + 8, p + 12).toString("ascii");
        const groupType = buf.readUInt32LE(p + 12);
        if (groupType === 0 && !results.has(label)) {
          p += groupSize;
          continue;
        }
        scanRange(p + 24, p + groupSize);
        p += groupSize;
      } else {
        const dataSize = buf.readUInt32LE(p + 4);
        const flags = buf.readUInt32LE(p + 8);
        const formId = buf.readUInt32LE(p + 12);
        if (results.has(recType)) {
          let payload = buf.subarray(p + 24, p + 24 + dataSize);
          if ((flags & 0x00040000) !== 0 && payload.length > 4) {
            payload = zlib.inflateSync(payload.subarray(4));
          }
          results.get(recType).push({
            formId,
            flags,
            subs: parseSubrecords(payload),
            localized,
          });
        }
        p += 24 + dataSize;
      }
    }
  }

  scanRange(pos, buf.length);
  return { results, localized };
}

function decodeCString(buf) {
  const zero = buf.indexOf(0);
  return buf
    .subarray(0, zero === -1 ? buf.length : zero)
    .toString("utf8")
    .trim();
}

function resolveFullName(subData, localized, stringsMap, baseStringsMap) {
  if (localized && subData.length === 4) {
    const strId = subData.readUInt32LE(0);
    return stringsMap.get(strId) || baseStringsMap.get(strId) || "";
  }
  return decodeCString(subData);
}

// --- All 32 Settlements across Mainland Skyrim + Dawnguard + Solstheim ---
const SKYRIM_LOCATIONS = [
  // Original 8 core settlements
  { id: "helgen", name: "Helgen", tier: "town" },
  { id: "riverwood", name: "Riverwood", tier: "town" },
  { id: "whiterun", name: "Whiterun", tier: "major_city" },
  { id: "rorikstead", name: "Rorikstead", tier: "remote_village" },
  { id: "falkreath", name: "Falkreath", tier: "town" },
  { id: "riften", name: "Riften", tier: "major_city" },
  { id: "windhelm", name: "Windhelm", tier: "major_city" },
  { id: "solitude", name: "Solitude", tier: "major_city" },
  // Remaining 8 holds & towns (M9)
  { id: "markarth", name: "Markarth", tier: "major_city" },
  { id: "morthal", name: "Morthal", tier: "town" },
  { id: "dawnstar", name: "Dawnstar", tier: "town" },
  { id: "winterhold", name: "Winterhold", tier: "town" },
  { id: "ivarstead", name: "Ivarstead", tier: "remote_village" },
  { id: "dragon_bridge", name: "Dragon Bridge", tier: "remote_village" },
  { id: "karthwasten", name: "Karthwasten", tier: "remote_village" },
  { id: "shors_stone", name: "Shor's Stone", tier: "remote_village" },
  // Missing Skyrim Villages, Mills, Mines & Landmarks (M10)
  { id: "kynesgrove", name: "Kynesgrove", tier: "remote_village" },
  { id: "darkwater_crossing", name: "Darkwater Crossing", tier: "remote_village" },
  { id: "stonehills", name: "Stonehills", tier: "remote_village" },
  { id: "old_hroldan", name: "Old Hroldan", tier: "remote_village" },
  { id: "left_hand_mine", name: "Left Hand Mine", tier: "remote_village" },
  { id: "mixwater_mill", name: "Mixwater Mill", tier: "remote_village" },
  { id: "angas_mill", name: "Anga's Mill", tier: "remote_village" },
  { id: "half_moon_mill", name: "Half-Moon Mill", tier: "remote_village" },
  { id: "heartwood_mill", name: "Heartwood Mill", tier: "remote_village" },
  { id: "high_hrothgar", name: "High Hrothgar", tier: "remote_village" },
  // Dawnguard DLC Strongholds
  { id: "castle_volkihar", name: "Castle Volkihar", tier: "major_city" },
  { id: "fort_dawnguard", name: "Fort Dawnguard", tier: "town" },
  // Dragonborn DLC — Solstheim Island
  { id: "raven_rock", name: "Raven Rock", tier: "major_city" },
  { id: "skaal_village", name: "Skaal Village", tier: "remote_village" },
  { id: "tel_mithryn", name: "Tel Mithryn", tier: "town" },
  { id: "thirsk_mead_hall", name: "Thirsk Mead Hall", tier: "remote_village" },
];

const MAINLAND_LOCATION_IDS = SKYRIM_LOCATIONS.slice(0, 26).map((l) => l.id);

const SKYRIM_ROADS = [
  // Original core road weights preserved 100% verbatim for existing test compatibility
  { from: "helgen", to: "riverwood", travel_hours: 3.0 },
  { from: "helgen", to: "falkreath", travel_hours: 6.0 },
  { from: "riverwood", to: "whiterun", travel_hours: 4.0 },
  { from: "whiterun", to: "rorikstead", travel_hours: 14.0 },
  { from: "whiterun", to: "windhelm", travel_hours: 18.0 },
  { from: "whiterun", to: "riften", travel_hours: 24.0 },
  { from: "rorikstead", to: "solitude", travel_hours: 16.0 },
  { from: "windhelm", to: "riften", travel_hours: 20.0 },
  // Mainland Hold & Village Roads
  { from: "solitude", to: "dragon_bridge", travel_hours: 4.0 },
  { from: "dragon_bridge", to: "morthal", travel_hours: 8.0 },
  { from: "dragon_bridge", to: "karthwasten", travel_hours: 10.0 },
  { from: "karthwasten", to: "markarth", travel_hours: 6.0 },
  { from: "rorikstead", to: "markarth", travel_hours: 12.0 },
  { from: "morthal", to: "whiterun", travel_hours: 14.0 },
  { from: "morthal", to: "stonehills", travel_hours: 4.0 },
  { from: "stonehills", to: "dawnstar", travel_hours: 7.0 },
  { from: "morthal", to: "dawnstar", travel_hours: 10.0 },
  { from: "dawnstar", to: "whiterun", travel_hours: 16.0 },
  { from: "dawnstar", to: "winterhold", travel_hours: 12.0 },
  { from: "winterhold", to: "windhelm", travel_hours: 10.0 },
  { from: "windhelm", to: "angas_mill", travel_hours: 4.0 },
  { from: "angas_mill", to: "dawnstar", travel_hours: 11.0 },
  { from: "windhelm", to: "kynesgrove", travel_hours: 3.5 },
  { from: "kynesgrove", to: "mixwater_mill", travel_hours: 4.5 },
  { from: "mixwater_mill", to: "darkwater_crossing", travel_hours: 4.0 },
  { from: "darkwater_crossing", to: "shors_stone", travel_hours: 6.0 },
  { from: "darkwater_crossing", to: "ivarstead", travel_hours: 7.0 },
  { from: "whiterun", to: "ivarstead", travel_hours: 12.0 },
  { from: "helgen", to: "ivarstead", travel_hours: 10.0 },
  { from: "ivarstead", to: "high_hrothgar", travel_hours: 5.0 },
  { from: "ivarstead", to: "heartwood_mill", travel_hours: 6.0 },
  { from: "heartwood_mill", to: "riften", travel_hours: 5.0 },
  { from: "ivarstead", to: "riften", travel_hours: 11.0 },
  { from: "riften", to: "shors_stone", travel_hours: 5.0 },
  { from: "shors_stone", to: "windhelm", travel_hours: 14.0 },
  { from: "falkreath", to: "half_moon_mill", travel_hours: 4.0 },
  { from: "half_moon_mill", to: "riverwood", travel_hours: 5.0 },
  { from: "markarth", to: "left_hand_mine", travel_hours: 2.0 },
  { from: "left_hand_mine", to: "old_hroldan", travel_hours: 5.0 },
  { from: "old_hroldan", to: "rorikstead", travel_hours: 6.0 },
  { from: "falkreath", to: "markarth", travel_hours: 18.0 },
  // Dawnguard Routes (Sea & Dayspring Pass)
  { from: "solitude", to: "castle_volkihar", travel_hours: 6.0 },
  { from: "dawnstar", to: "castle_volkihar", travel_hours: 10.0 },
  { from: "riften", to: "fort_dawnguard", travel_hours: 5.0 },
  // Solstheim Sea Ferry & Island Roads (Dragonborn DLC)
  { from: "windhelm", to: "raven_rock", travel_hours: 16.0 },
  { from: "raven_rock", to: "tel_mithryn", travel_hours: 5.0 },
  { from: "raven_rock", to: "skaal_village", travel_hours: 9.0 },
  { from: "skaal_village", to: "thirsk_mead_hall", travel_hours: 4.0 },
  { from: "thirsk_mead_hall", to: "tel_mithryn", travel_hours: 4.5 },
];

const SKYRIM_FACTIONS = [
  { id: "stormcloaks", name: "Stormcloaks", internal_spread_hours: 4.0 },
  { id: "imperial_legion", name: "Imperial Legion", internal_spread_hours: 4.0 },
  { id: "companions", name: "The Companions", internal_spread_hours: 3.0 },
  { id: "thieves_guild", name: "Thieves Guild", internal_spread_hours: 6.0 },
  { id: "college_of_winterhold", name: "College of Winterhold", internal_spread_hours: 3.5 },
  { id: "dark_brotherhood", name: "Dark Brotherhood", internal_spread_hours: 5.0 },
  { id: "bards_college", name: "Bards College", internal_spread_hours: 3.0 },
  { id: "vigilants_of_stendarr", name: "Vigilants of Stendarr", internal_spread_hours: 6.0 },
  { id: "blades", name: "The Blades", internal_spread_hours: 4.0 },
  { id: "greybeards", name: "Greybeards", internal_spread_hours: 8.0 },
  { id: "thalmor", name: "Thalmor", internal_spread_hours: 4.5 },
  { id: "silver_blood", name: "Silver-Blood Family", internal_spread_hours: 4.0 },
  // DLC Factions (M10)
  { id: "dawnguard", name: "The Dawnguard", internal_spread_hours: 3.5 },
  { id: "volkihar_vampires", name: "Volkihar Vampire Clan", internal_spread_hours: 4.0 },
  { id: "house_redoran", name: "House Redoran", internal_spread_hours: 4.5 },
  { id: "skaal", name: "The Skaal", internal_spread_hours: 3.0 },
  { id: "house_telvanni", name: "House Telvanni", internal_spread_hours: 5.0 },
];

// 13 Elder Scrolls Birthsigns / Standing Stones
const BIRTHSIGNS = [
  "The Warrior",
  "The Mage",
  "The Thief",
  "The Lover",
  "The Lord",
  "The Lady",
  "The Steed",
  "The Apprentice",
  "The Atronach",
  "The Ritual",
  "The Shadow",
  "The Tower",
  "The Serpent",
];

const HANDCRAFTED_BIRTHSIGNS = {
  "0x0002bf9e": "The Warrior",
  "0x0002bfa2": "The Lord",
  "0x00013482": "The Steed",
  "0x0001a677": "The Lord",
  riften_guard: "The Tower",
  rorik_farmer: "The Lady",
};

function assignBirthsign(formIdNum, traits, factions, role) {
  const fSet = new Set(factions);
  const tSet = new Set(traits);
  let pool = BIRTHSIGNS;
  if (fSet.has("college_of_winterhold") || fSet.has("house_telvanni") || tSet.has("mage")) {
    pool = ["The Mage", "The Apprentice", "The Atronach", "The Ritual"];
  } else if (fSet.has("volkihar_vampires")) {
    pool = ["The Shadow", "The Ritual", "The Serpent", "The Lord"];
  } else if (fSet.has("thieves_guild") || fSet.has("dark_brotherhood")) {
    pool = ["The Thief", "The Shadow", "The Tower", "The Serpent"];
  } else if (
    fSet.has("companions") ||
    fSet.has("stormcloaks") ||
    fSet.has("imperial_legion") ||
    fSet.has("dawnguard") ||
    tSet.has("guard") ||
    tSet.has("warrior")
  ) {
    pool = ["The Warrior", "The Lord", "The Steed", "The Tower"];
  } else if (tSet.has("bard") || tSet.has("innkeeper") || fSet.has("bards_college")) {
    pool = ["The Lover", "The Lady", "The Thief", "The Steed"];
  } else if (tSet.has("devout") || fSet.has("skaal") || fSet.has("greybeards")) {
    pool = ["The Ritual", "The Lady", "The Atronach", "The Lord"];
  } else if (role === "Blacksmith" || tSet.has("merchant")) {
    pool = ["The Steed", "The Tower", "The Lady", "The Warrior"];
  }
  return pool[Math.abs(formIdNum) % pool.length];
}

const HUMANOID_RACES = new Set([
  "Nord",
  "Imperial",
  "Breton",
  "Redguard",
  "Dark Elf",
  "High Elf",
  "Wood Elf",
  "Orc",
  "Khajiit",
  "Argonian",
  "Elder",
  "Snow Elf",
]);

const SKIP_EDID_PREFIXES = [
  "enc",
  "lvl",
  "test",
  "zzz",
  "audio",
  "voice",
  "dummy",
  "fx",
  "marker",
  "corpse",
  "dead",
  "preset",
  "player",
  "summon",
  "ghost",
  "skeleton",
  "draugr",
  "bandit",
  "forsworn",
  "falmer",
  "warlock",
  "necromancer",
  "vampire",
  "dwarven",
  "da0",
  "mq101dead",
  "cwfield",
  "cwsoldier",
  "cwguard",
  "we",
  "dun",
  "dlc1enc",
  "dlc1lvl",
  "dlc2enc",
  "dlc2lvl",
  "dlc2cultist",
  "dlc2reaver",
  "dlc2ash",
];

const SKIP_EXACT_NAMES = new Set([
  "Prisoner",
  "Corpse",
  "Dremora",
  "Spectral Assassin",
  "Hero of Sovngarde",
  "Bandit",
  "Bandit Outlaw",
  "Bandit Thug",
  "Bandit Highwayman",
  "Bandit Plunderer",
  "Bandit Marauder",
  "Bandit Chief",
  "Forsworn",
  "Forsworn Forager",
  "Forsworn Pillager",
  "Forsworn Looter",
  "Forsworn Briarheart",
  "Necromancer",
  "Vampire",
  "Vampire Thrall",
  "Vampire Fledgling",
  "Vampire Blooded",
  "Vampire Mistwalker",
  "Vampire Nightstalker",
  "Vampire Master",
  "Skeleton",
  "Draugr",
  "Imperial Soldier",
  "Stormcloak Soldier",
  "Thalmor Soldier",
  "Thalmor Wizard",
  "Afflicted",
  "Silver Hand",
  "Hunter",
  "Vigilant of Stendarr",
  "Cultist",
  "Reaver",
  "Reaver Marauder",
  "Reaver Lord",
  "Soul",
  "Nord",
  "Imperial",
  "Breton",
  "Redguard",
  "Dark Elf",
  "High Elf",
  "Wood Elf",
  "Orc",
  "Khajiit",
  "Argonian",
]);

function inferLocation(edidLower, nameLower, factionEdidsLower, formId, source) {
  const hay = [edidLower, nameLower, ...factionEdidsLower].join(" ");

  // 1. Dragonborn / Solstheim DLC
  if (source === "dragonborn" || hay.includes("dlc2")) {
    if (
      hay.includes("skaal") ||
      hay.includes("frea") ||
      hay.includes("storn") ||
      hay.includes("deor") ||
      hay.includes("fanari") ||
      hay.includes("edla") ||
      hay.includes("morwen") ||
      hay.includes("nikulas") ||
      hay.includes("oslac") ||
      hay.includes("tharstan")
    )
      return "skaal_village";
    if (
      hay.includes("telmithryn") ||
      hay.includes("telvanni") ||
      hay.includes("neloth") ||
      hay.includes("talvas") ||
      hay.includes("varona") ||
      hay.includes("drovas") ||
      hay.includes("elynea") ||
      hay.includes("ildari")
    )
      return "tel_mithryn";
    if (
      hay.includes("thirsk") ||
      hay.includes("bujold") ||
      hay.includes("kuvar") ||
      hay.includes("halbarn") ||
      hay.includes("hilund") ||
      hay.includes("elmus")
    )
      return "thirsk_mead_hall";
    return "raven_rock";
  }

  // 2. Dawnguard DLC
  if (source === "dawnguard" || hay.includes("dlc1")) {
    if (
      hay.includes("volkihar") ||
      hay.includes("vampire") ||
      hay.includes("harkon") ||
      hay.includes("serana") ||
      hay.includes("valerica") ||
      hay.includes("orthjolf") ||
      hay.includes("vingalmo") ||
      hay.includes("fura") ||
      hay.includes("ronthil") ||
      hay.includes("feran") ||
      hay.includes("garen") ||
      hay.includes("hestla") ||
      hay.includes("stalf") ||
      hay.includes("salonia") ||
      hay.includes("cattle")
    )
      return "castle_volkihar";
    if (
      hay.includes("dawnguard") ||
      hay.includes("isran") ||
      hay.includes("celann") ||
      hay.includes("durak") ||
      hay.includes("agmar") ||
      hay.includes("florentius") ||
      hay.includes("gunmar") ||
      hay.includes("sorine") ||
      hay.includes("beleval") ||
      hay.includes("ingjard") ||
      hay.includes("tolan") ||
      hay.includes("dexi") ||
      hay.includes("gelebor")
    )
      return "fort_dawnguard";
    return formId % 2 === 0 ? "fort_dawnguard" : "castle_volkihar";
  }

  // 3. Specific Skyrim Villages, Mills, Mines & Landmarks
  if (hay.includes("highhrothgar") || hay.includes("greybeard") || hay.includes("arngeir") || hay.includes("borri") || hay.includes("einarth") || hay.includes("wulfgar"))
    return "high_hrothgar";
  if (hay.includes("kynesgrove") || hay.includes("iddra") || hay.includes("dravynea") || hay.includes("kjeld") || hay.includes("rogatus"))
    return "kynesgrove";
  if (hay.includes("darkwater") || hay.includes("anneke") || hay.includes("verner") || hay.includes("sond") || hay.includes("derkeethus"))
    return "darkwater_crossing";
  if (hay.includes("stonehills") || hay.includes("gestur") || hay.includes("bryling") || hay.includes("pactur") || hay.includes("swanhvir"))
    return "stonehills";
  if (hay.includes("oldhroldan") || hay.includes("hroldan") || hay.includes("eydis") || hay.includes("leontius"))
    return "old_hroldan";
  if (hay.includes("lefthand") || hay.includes("kolskeggr") || hay.includes("pavo") || hay.includes("gat"))
    return "left_hand_mine";
  if (hay.includes("mixwater") || hay.includes("gilfre")) return "mixwater_mill";
  if (hay.includes("angasmill") || hay.includes("aeris") || hay.includes("aeri")) return "angas_mill";
  if (hay.includes("halfmoon") || hay.includes("hert") || hay.includes("hern")) return "half_moon_mill";
  if (hay.includes("heartwood") || hay.includes("grosta") || hay.includes("leifnar")) return "heartwood_mill";
  if (hay.includes("riverwood")) return "riverwood";
  if (hay.includes("helgen")) return "helgen";
  if (hay.includes("rorikstead")) return "rorikstead";
  if (hay.includes("ivarstead")) return "ivarstead";
  if (hay.includes("dragonbridge")) return "dragon_bridge";
  if (hay.includes("karthwasten")) return "karthwasten";
  if (hay.includes("shorsstone")) return "shors_stone";

  // 4. 9 Hold Capitals
  if (hay.includes("whiterun") || hay.includes("companions") || hay.includes("jorrvaskr")) return "whiterun";
  if (
    hay.includes("solitude") ||
    hay.includes("haafingar") ||
    hay.includes("bardscollege") ||
    hay.includes("imperiallegion") ||
    hay.includes("thalmor")
  )
    return "solitude";
  if (hay.includes("windhelm") || hay.includes("eastmarch") || hay.includes("stormcloak")) return "windhelm";
  if (hay.includes("riften") || hay.includes("rift") || hay.includes("thievesguild")) return "riften";
  if (hay.includes("markarth") || hay.includes("reach") || hay.includes("silverblood")) return "markarth";
  if (hay.includes("falkreath") || hay.includes("darkbrotherhood")) return "falkreath";
  if (hay.includes("morthal") || hay.includes("hjaalmarch")) return "morthal";
  if (hay.includes("dawnstar") || hay.includes("pale")) return "dawnstar";
  if (hay.includes("winterhold") || hay.includes("collegeofwinterhold")) return "winterhold";

  return MAINLAND_LOCATION_IDS[formId % MAINLAND_LOCATION_IDS.length];
}

function inferFactions(factionEdidsLower, locationId, source) {
  const out = new Set();
  for (const f of factionEdidsLower) {
    if (f.includes("stormcloak") || f.includes("cwsons")) out.add("stormcloaks");
    if (f.includes("imperiallegion") || f.includes("cwimperial")) out.add("imperial_legion");
    if (f.includes("companions")) out.add("companions");
    if (f.includes("thievesguild")) out.add("thieves_guild");
    if (f.includes("collegeofwinterhold") || f.includes("mg0")) out.add("college_of_winterhold");
    if (f.includes("darkbrotherhood") || f.includes("db")) out.add("dark_brotherhood");
    if (f.includes("bardscollege")) out.add("bards_college");
    if (f.includes("vigilant")) out.add("vigilants_of_stendarr");
    if (f.includes("blades")) out.add("blades");
    if (f.includes("greybeard")) out.add("greybeards");
    if (f.includes("thalmor")) out.add("thalmor");
    if (f.includes("silverblood")) out.add("silver_blood");
    if (f.includes("dawnguard") || f.includes("dlc1hunter")) out.add("dawnguard");
    if (f.includes("volkihar") || f.includes("dlc1vampire")) out.add("volkihar_vampires");
    if (f.includes("redoran") || f.includes("ravenrock")) out.add("house_redoran");
    if (f.includes("skaal")) out.add("skaal");
    if (f.includes("telvanni") || f.includes("telmithryn")) out.add("house_telvanni");
  }
  if (source === "dawnguard" && locationId === "castle_volkihar") out.add("volkihar_vampires");
  if (source === "dawnguard" && locationId === "fort_dawnguard") out.add("dawnguard");
  if (source === "dragonborn" && locationId === "skaal_village") out.add("skaal");
  if (source === "dragonborn" && locationId === "tel_mithryn") out.add("house_telvanni");
  if (source === "dragonborn" && locationId === "raven_rock") out.add("house_redoran");
  return [...out];
}

function inferRoleAndTraits(edidLower, factionEdidsLower, isUnique, isEssential, source) {
  const traits = [isUnique ? "quest_npc" : "non_quest_npc"];
  if (source !== "skyrim") traits.push(`dlc_${source}`);
  if (isEssential) traits.push("essential");
  const hay = [edidLower, ...factionEdidsLower].join(" ");
  let role = isUnique ? "named citizen" : "local resident";
  if (hay.includes("jarl")) {
    traits.push("noble", "jarl");
    role = "Jarl";
  } else if (hay.includes("guard")) {
    traits.push("guard", "vigilant");
    role = "Hold guard";
  } else if (hay.includes("blacksmith") || hay.includes("smith")) {
    traits.push("merchant", "craftsman");
    role = "Blacksmith";
  } else if (hay.includes("innkeeper") || hay.includes("tavern")) {
    traits.push("innkeeper", "rumor_hub");
    role = "Innkeeper";
  } else if (hay.includes("merchant") || hay.includes("vendor") || hay.includes("trader")) {
    traits.push("merchant");
    role = "Merchant";
  } else if (hay.includes("priest") || hay.includes("temple") || hay.includes("shaman")) {
    traits.push("devout");
    role = "Priest / Shaman";
  } else if (hay.includes("wizard") || hay.includes("mage") || hay.includes("college") || hay.includes("telvanni")) {
    traits.push("scholar", "mage");
    role = "Mage";
  } else if (hay.includes("housecarl") || hay.includes("steward")) {
    traits.push("loyal", "warrior");
    role = "Housecarl / Steward";
  } else if (hay.includes("bard")) {
    traits.push("bard", "rumor_hub");
    role = "Bard";
  } else if (hay.includes("farmer") || hay.includes("farm") || hay.includes("mill") || hay.includes("miner")) {
    traits.push("hardworking");
    role = "Worker / Miner";
  }
  return { traits, role };
}

function main() {
  const bsaPath = path.join(DEFAULT_DATA_DIR, "Skyrim - Interface.bsa");
  if (!fs.existsSync(bsaPath)) {
    console.error(`Skyrim - Interface.bsa not found in: ${DEFAULT_DATA_DIR}`);
    process.exit(1);
  }

  const t0 = Date.now();
  const stringBuffers = readFilesFromBsa(
    bsaPath,
    MASTERS.map((m) => m.strings)
  );
  const stringsByMaster = new Map();
  for (const m of MASTERS) {
    const buf = stringBuffers.get(m.strings);
    stringsByMaster.set(m.source, buf ? parseStringsFile(buf) : new Map());
  }
  const baseStrings = stringsByMaster.get("skyrim");
  console.log(
    `Loaded localized strings for ${stringsByMaster.size} masters in ${Date.now() - t0}ms (skyrim=${baseStrings.size}, dawnguard=${stringsByMaster.get("dawnguard").size}, hearthfires=${stringsByMaster.get("hearthfires").size}, dragonborn=${stringsByMaster.get("dragonborn").size}).`
  );

  // Build shared RACE & FACT tables across all 4 ESMs
  const raceMap = new Map();
  const factMap = new Map();
  const parsedMasters = [];

  for (const m of MASTERS) {
    const esmPath = path.join(DEFAULT_DATA_DIR, m.file);
    if (!fs.existsSync(esmPath)) {
      console.warn(`Skipping missing master: ${esmPath}`);
      continue;
    }
    const tM = Date.now();
    const { results, localized } = parseEsmRecords(esmPath, ["RACE", "FACT", "NPC_"]);
    const sMap = stringsByMaster.get(m.source);
    parsedMasters.push({ master: m, results, localized, sMap });

    for (const rec of results.get("RACE")) {
      let edid = "";
      let full = "";
      for (const s of rec.subs) {
        if (s.type === "EDID") edid = decodeCString(s.data);
        else if (s.type === "FULL") full = resolveFullName(s.data, localized, sMap, baseStrings);
      }
      const clean = full.replace(/\s*Vampire$/i, "").trim();
      raceMap.set(rec.formId, clean || edid || "Nord");
      if (m.prefix !== 0) {
        const normId = ((m.prefix << 24) | (rec.formId & 0x00ffffff)) >>> 0;
        raceMap.set(normId, clean || edid || "Nord");
      }
    }
    for (const rec of results.get("FACT")) {
      let edid = "";
      let full = "";
      for (const s of rec.subs) {
        if (s.type === "EDID") edid = decodeCString(s.data);
        else if (s.type === "FULL") full = resolveFullName(s.data, localized, sMap, baseStrings);
      }
      factMap.set(rec.formId, { edid, name: full });
      if (m.prefix !== 0) {
        const normId = ((m.prefix << 24) | (rec.formId & 0x00ffffff)) >>> 0;
        factMap.set(normId, { edid, name: full });
      }
    }
    console.log(
      `Parsed ${m.file}: RACE=${results.get("RACE").length}, FACT=${results.get("FACT").length}, NPC_=${results.get("NPC_").length} in ${Date.now() - tM}ms.`
    );
  }

  // Preserve hand-crafted deep-lore profiles (ignore auto-extracted `[EDID: ...]` entries for 100% idempotency)
  const existingPack = JSON.parse(fs.readFileSync(WORLD_PACK_PATH, "utf8"));
  const preservedById = new Map();
  const preservedNames = new Set();
  for (const npc of existingPack.npcs || []) {
    if (typeof npc.base_lore === "string" && npc.base_lore.includes("[EDID:")) continue;
    if (!npc.traits.includes("quest_npc") && !npc.traits.includes("non_quest_npc")) {
      npc.traits.push(npc.id.startsWith("0x") ? "quest_npc" : "non_quest_npc");
    }
    if (!npc.birthsign) {
      npc.birthsign = HANDCRAFTED_BIRTHSIGNS[npc.id.toLowerCase()] || "The Warrior";
    }
    preservedById.set(npc.id.toLowerCase(), npc);
    preservedNames.add(npc.name.toLowerCase());
  }

  const extractedNpcs = [];
  const seenIds = new Set([...preservedById.keys()]);
  const seenNonUniqueNamePerLoc = new Set();
  const countsBySource = { skyrim: 0, dawnguard: 0, hearthfires: 0, dragonborn: 0 };
  let questCount = 0;
  let nonQuestCount = 0;

  for (const { master, results, localized, sMap } of parsedMasters) {
    for (const rec of results.get("NPC_")) {
      // Skip base-game overrides inside DLC ESMs (already extracted from Skyrim.esm)
      if (master.prefix !== 0 && (rec.formId >>> 24) === 0) continue;

      let edid = "";
      let full = "";
      let acbsFlags = 0;
      let raceId = 0;
      let hasTemplate = false;
      const factionIds = [];

      for (const s of rec.subs) {
        if (s.type === "EDID") edid = decodeCString(s.data);
        else if (s.type === "FULL") full = resolveFullName(s.data, localized, sMap, baseStrings);
        else if (s.type === "ACBS" && s.data.length >= 4) acbsFlags = s.data.readUInt32LE(0);
        else if (s.type === "RNAM" && s.data.length >= 4) raceId = s.data.readUInt32LE(0);
        else if (s.type === "TPLT" && s.data.length >= 4) hasTemplate = true;
        else if (s.type === "SNAM" && s.data.length >= 4) factionIds.push(s.data.readUInt32LE(0));
      }

      if (!full || full.length < 2 || full.length > 48) continue;
      if (SKIP_EXACT_NAMES.has(full)) continue;
      if (/^[0-9_\[\]<>{}]+/.test(full) || full.includes("TEST") || full.includes("Dead ")) continue;

      const edidLower = edid.toLowerCase();
      const isUnique = (acbsFlags & 0x00000020) !== 0;
      const isEssential = (acbsFlags & 0x00000002) !== 0;
      const isFemale = (acbsFlags & 0x00000001) !== 0;

      if (!isUnique && hasTemplate && !edidLower.includes("guard")) continue;
      if (!isUnique && SKIP_EDID_PREFIXES.some((p) => edidLower.startsWith(p))) continue;

      const race = raceMap.get(raceId) || "";
      if (!HUMANOID_RACES.has(race)) continue;

      const normFormId =
        master.prefix === 0
          ? rec.formId >>> 0
          : (((master.prefix << 24) | (rec.formId & 0x00ffffff)) >>> 0);
      const formIdHex = `0x${normFormId.toString(16).toUpperCase().padStart(8, "0")}`;
      const formIdKey = formIdHex.toLowerCase();
      if (seenIds.has(formIdKey) || preservedNames.has(full.toLowerCase())) continue;
      seenIds.add(formIdKey);

      const factionEdidsLower = factionIds
        .map((fid) => factMap.get(fid)?.edid?.toLowerCase() || "")
        .filter(Boolean);

      const locationId = inferLocation(
        edidLower,
        full.toLowerCase(),
        factionEdidsLower,
        normFormId,
        master.source
      );
      if (!isUnique) {
        const dedupKey = `${locationId}::${full.toLowerCase()}`;
        if (seenNonUniqueNamePerLoc.has(dedupKey)) continue;
        seenNonUniqueNamePerLoc.add(dedupKey);
      }

      const factions = inferFactions(factionEdidsLower, locationId, master.source);
      const { traits, role } = inferRoleAndTraits(
        edidLower,
        factionEdidsLower,
        isUnique,
        isEssential,
        master.source
      );
      const birthsign = assignBirthsign(normFormId, traits, factions, role);
      const locName = SKYRIM_LOCATIONS.find((l) => l.id === locationId)?.name || locationId;

      countsBySource[master.source]++;
      if (isUnique) questCount++;
      else nonQuestCount++;

      extractedNpcs.push({
        id: formIdHex,
        name: full,
        race,
        gender: isFemale ? "Female" : "Male",
        current_location: locationId,
        factions,
        traits,
        base_lore: `${full} (${role}) of ${locName}, born under ${birthsign}. [EDID: ${edid}]`,
        player_relationship: 0.0,
        capabilities: [
          "send_async_message",
          "perceive_surroundings",
          "get_relationship",
          "adjust_relationship",
        ],
        voice_profile: null,
        backstory: "",
        motivations: [],
        values_and_taboos: [],
        speech_style: "",
        social_links: [],
        knowledge_boundaries: [`Knows ${locName} and rumors reaching the settlement`],
        quest_archetypes: [],
        birthsign,
      });
    }
  }

  extractedNpcs.sort(
    (a, b) => a.current_location.localeCompare(b.current_location) || a.name.localeCompare(b.name)
  );
  const mergedNpcs = [...preservedById.values(), ...extractedNpcs];

  // Preserve existing global_lore and ensure the Standing Stones / 13 Birthsigns lore node is present once
  const globalLore = (existingPack.global_lore || []).filter((g) => g.id !== "lore_birthsigns");
  globalLore.push({
    id: "lore_birthsigns",
    kind: "lore",
    label: "The 13 Birthsigns & Standing Stones",
    summary:
      "Every mortal in Tamriel is born under one of 13 celestial constellations (The Warrior, Mage, Thief, Lover, Lord, Lady, Steed, Apprentice, Atronach, Ritual, Shadow, Tower, and Serpent), shaping temperament and destiny.",
    game_time: 0.0,
    metadata: { birthsigns: BIRTHSIGNS },
  });

  const updatedPack = {
    game_id: existingPack.game_id || "skyrim",
    name: existingPack.name || "The Elder Scrolls V: Skyrim",
    version: "0.3.0",
    locations: SKYRIM_LOCATIONS,
    roads: SKYRIM_ROADS,
    factions: SKYRIM_FACTIONS,
    npcs: mergedNpcs,
    global_lore: globalLore,
    supported_tools: existingPack.supported_tools || [],
    quest_mappings: existingPack.quest_mappings || [],
  };

  fs.writeFileSync(WORLD_PACK_PATH, JSON.stringify(updatedPack, null, 2), "utf8");

  const byLoc = {};
  const bySign = {};
  for (const n of mergedNpcs) {
    byLoc[n.current_location] = (byLoc[n.current_location] || 0) + 1;
    bySign[n.birthsign || "None"] = (bySign[n.birthsign || "None"] || 0) + 1;
  }

  console.log(`\nWrote ${WORLD_PACK_PATH}`);
  console.log(
    `Total NPCs: ${mergedNpcs.length} (preserved=${preservedById.size}, quest_npc=${questCount}, non_quest_npc=${nonQuestCount})`
  );
  console.log("Extracted by Master ESM:", countsBySource);
  console.log(`Settlements (${SKYRIM_LOCATIONS.length}):`, byLoc);
  console.log("Birthsigns distribution (13 constellations):", bySign);
}

main();
