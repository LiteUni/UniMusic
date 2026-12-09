const axios = require("axios");
const cheerio = require("cheerio");
const CryptoJS = require("crypto-js");
const dayjs = require("dayjs");
const qs = require("qs");
const he = require("he");
const bigInt = require("big-integer");

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

module.exports = {
  platform: "MockSource",
  version: "1.2.3",
  author: "UniMusicTest",
  supportedSearchType: ["music", "sheet"],
  userVariables: [{ key: "apiBase", name: "API Base" }, { key: "token", name: "Token" }],
  async search(query, page, type) {
    const vars = env.getUserVariables();
    const client = axios.create({ baseURL: vars.apiBase });
    const sig = CryptoJS.MD5(query + ":" + page).toString();
    const queryStr = qs.stringify({ q: query, page, type, sig });
    const resp = await client.get("/search?" + queryStr, {
      headers: { "x-token": vars.token || "" },
    });
    const $ = cheerio.load(resp.data.html);
    const title = he.decode($(".song-title").text().trim());
    const idBig = bigInt("9007199254740993").add(1).toString();
    const dateLabel = dayjs("2026-06-04").format("YYYY/MM/DD");
    await sleep(15);
    return {
      isEnd: true,
      data: [
        {
          id: 42,
          title,
          artist: "Tester",
          album: dateLabel,
          bigId: idBig,
          sig,
          receivedType: type,
        },
      ],
    };
  },
  async getMediaSource(musicItem, quality) {
    const vars = env.getUserVariables();
    const resp = await axios.get(vars.apiBase + "/source", {
      params: { id: musicItem.id, quality },
    });
    return {
      url: resp.data.url,
      headers: { Referer: vars.apiBase },
      quality,
    };
  },
  async getLyric(musicItem) {
    const vars = env.getUserVariables();
    const resp = await axios.get(vars.apiBase + "/lyric/" + musicItem.id);
    return {
      rawLrc: resp.data.lrc,
      translation: resp.data.trans,
    };
  },
  async getMusicSheetInfo(sheet, page) {
    return {
      isEnd: true,
      sheetItem: { id: sheet.id, title: "My Sheet" },
      musicList: [{ id: 99, title: "Sheet Track " + page }],
    };
  },
};
