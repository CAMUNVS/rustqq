'use strict';

const { fail, identifier, flag, integer, nativeId } = require('./common.cjs');

// QQ group roles: 4 owner, 3 administrator, anything else an ordinary member.
const roleName = role => role === 4 ? 'owner' : role === 3 ? 'admin' : 'member';
const GROUP_REQUEST = /^g:(\d{1,20}):(\d{1,3}):(\d{1,24})$/;
const FRIEND_REQUEST = /^f:(u_[\w-]{1,64}):(\d{1,24})$/;

function text(value, name, max, fallback) {
  if (value === undefined || value === null) {
    if (fallback === undefined) throw fail(`${name} 不能为空`);
    return fallback;
  }
  if (typeof value !== 'string' || [...value].length > max || /[\u0000-\u001f]/.test(value)) throw fail(`${name} 必须是不超过 ${max} 个字符的文本`);
  return value;
}

function messageRef(value) {
  if (!value || typeof value !== 'object' || ![1, 2, 100].includes(value.chatType) || typeof value.peerUid !== 'string' || !value.peerUid
    || value.peerUid.length > 64 || !nativeId(value.msgId)) return null;
  return { chatType: value.chatType, peerUid: value.peerUid, msgId: value.msgId };
}

// Returns a validated action, or null when `request.action` is not handled here.
function validate(request, params) {
  const group = () => identifier(params.group_id, 'group_id');
  const user = () => identifier(params.user_id, 'user_id');
  switch (request.action) {
    case 'set_group_kick': return { kind: 'group_kick', group: group(), user: user(), refuse: flag(params.reject_add_request, 'reject_add_request', false) };
    case 'set_group_ban': return { kind: 'group_ban', group: group(), user: user(), duration: integer(params.duration, 'duration', 0, 2592000, 1800) };
    case 'set_group_whole_ban': return { kind: 'group_whole_ban', group: group(), enable: flag(params.enable, 'enable', true) };
    case 'set_group_admin': return { kind: 'group_admin', group: group(), user: user(), enable: flag(params.enable, 'enable', true) };
    case 'set_group_card': return { kind: 'group_card', group: group(), user: user(), card: text(params.card, 'card', 60, '') };
    case 'set_group_name': {
      const name = text(params.group_name, 'group_name', 48);
      if (!name.trim()) throw fail('group_name 不能为空');
      return { kind: 'group_name', group: group(), name };
    }
    case 'set_group_leave': return { kind: 'group_leave', group: group(), dismiss: flag(params.is_dismiss, 'is_dismiss', false) };
    case 'set_group_add_request': {
      const match = typeof params.flag === 'string' ? GROUP_REQUEST.exec(params.flag) : null;
      if (!match) throw fail('flag 无效：请使用入群申请事件里的 flag', 1404);
      return { kind: 'group_request', group: match[1], type: Number(match[2]), seq: match[3], approve: flag(params.approve, 'approve', true), reason: text(params.reason, 'reason', 256, '') };
    }
    case 'set_friend_add_request': {
      const match = typeof params.flag === 'string' ? FRIEND_REQUEST.exec(params.flag) : null;
      if (!match) throw fail('flag 无效：请使用好友申请事件里的 flag', 1404);
      return { kind: 'friend_request', uid: match[1], reqTime: match[2], approve: flag(params.approve, 'approve', true) };
    }
    case 'delete_msg': {
      const ref = messageRef(params.openqq_ref);
      if (!ref) throw fail('message_id 无效或已过期（仅支持本次运行期间收发过的消息）', 1404);
      return { kind: 'delete_msg', ref };
    }
    case 'set_msg_emoji_like': {
      const ref = messageRef(params.openqq_ref);
      if (!ref) throw fail('message_id 无效或已过期（仅支持本次运行期间收发过或被引用的消息）', 1404);
      if (ref.chatType !== 2) throw fail('只有群消息可以添加表情回应');
      const emoji = typeof params.emoji_id === 'number' ? String(params.emoji_id) : params.emoji_id;
      if (typeof emoji !== 'string' || !/^\d{1,10}$/.test(emoji)) throw fail('emoji_id 必须是表情编号（数字）');
      return { kind: 'emoji_like', ref, emoji, set: flag(params.set, 'set', true) };
    }
    case 'send_like': return { kind: 'send_like', user: user(), times: integer(params.times, 'times', 1, 20, 1) };
    case 'qzone_publish': {
      const content = text(params.content, 'content', 4000);
      if (!content.trim()) throw fail('说说内容不能为空');
      const images = params.images === undefined ? [] : params.images;
      if (!Array.isArray(images) || images.length > 9) throw fail('images 必须是 0 到 9 张图片路径');
      return { kind: 'qzone_publish', content, images: images.map((p, i) => text(p, `images[${i}]`, 260)) };
    }
    case 'qzone_delete': {
      const tid = text(params.tid, 'tid', 64, '');
      return { kind: 'qzone_delete', tid };
    }
    case 'qzone_comment': {
      const content = text(params.content, 'content', 1000);
      if (!content.trim()) throw fail('评论内容不能为空');
      return { kind: 'qzone_comment', tid: text(params.tid, 'tid', 64, ''), content };
    }
    case 'qzone_forward': {
      return { kind: 'qzone_forward', tid: text(params.tid, 'tid', 64, ''), content: text(params.content, 'content', 1000, '') };
    }
    case 'get_friend_list': return { kind: 'friend_list' };
    case 'get_group_list': return { kind: 'group_list' };
    case 'get_group_info': return { kind: 'group_info', group: group() };
    case 'get_group_member_list': return { kind: 'group_member_list', group: group() };
    case 'get_group_member_info': return { kind: 'group_member_info', group: group(), user: user() };
    case 'get_stranger_info': return { kind: 'stranger_info', user: user() };
    default: return null;
  }
}

const kinds = new Set(['group_kick', 'group_ban', 'group_whole_ban', 'group_admin', 'group_card', 'group_name', 'group_leave', 'group_request', 'friend_request',
  'delete_msg', 'emoji_like', 'send_like', 'qzone_publish', 'qzone_delete', 'qzone_comment', 'qzone_forward', 'friend_list', 'group_list', 'group_info', 'group_member_list', 'group_member_info', 'stranger_info']);

// QQ reports refusals inside the resolved value; methods that return nothing are treated as accepted.
function outcome(result, what) {
  if (result === undefined || result === null || typeof result !== 'object') return result;
  const code = typeof result.errCode === 'number' ? result.errCode : typeof result.result === 'number' ? result.result : 0;
  if (code !== 0) throw fail(`QQ 拒绝${what}：${result.errMsg || code}`, 1500);
  return result;
}

function groupOf(item) {
  return { group_id: Number(item.groupCode), group_name: String(item.groupName ?? ''), member_count: Number(item.memberCount ?? 0), max_member_count: Number(item.maxMember ?? 0) };
}

function memberOf(group, info) {
  const number = value => /^\d+$/.test(String(value ?? '')) ? Number(value) : 0;
  return { group_id: Number(group), user_id: number(info.uin), nickname: String(info.nick ?? ''), card: String(info.cardName ?? ''), sex: 'unknown', age: 0, area: '',
    join_time: number(info.joinTime), last_sent_time: number(info.lastSpeakTime), level: String(info.memberRealLevel ?? 0), role: roleName(info.role), unfriendly: false,
    title: String(info.memberSpecialTitle ?? ''), title_expire_time: 0, card_changeable: false, shut_up_timestamp: number(info.shutUpTime) };
}

// QQ's sex enum: 1 male, 2 female, anything else unknown.
function strangerOf(user, detail) {
  const core = detail?.simpleInfo?.coreInfo ?? {};
  const info = detail?.simpleInfo?.baseInfo ?? {};
  const number = value => Number.isSafeInteger(Number(value)) && Number(value) >= 0 ? Number(value) : 0;
  return { user_id: Number(user), nickname: String(core.nick ?? detail?.nick ?? ''), sex: info.sex === 1 ? 'male' : info.sex === 2 ? 'female' : 'unknown', age: number(info.age) };
}

// 主程序扫码登录后保存的网页登录态（qzone-login.exe 写入 data/qzone_cookie.json）。
// 新版 QQ 的注入层读不到 cookie，只能靠这份。
function savedCookie() {
  try {
    const fs = require('node:fs');
    const path = require('node:path');
    const p = path.join(__dirname, '..', 'data', 'qzone_cookie.json');
    const j = JSON.parse(fs.readFileSync(p, 'utf8'));
    return typeof j.cookie === 'string' ? j.cookie : '';
  } catch {
    return '';
  }
}

// QQ 的登录态 cookie 归 MSF 管，按域名换一段 "k=v; k=v"。各版本方法名不一，逐个试。
async function domainCookies(session, domain) {
  const services = [];
  for (const getter of ['getMSFService', 'getWebService', 'getLoginService']) {
    let svc;
    try { svc = session[getter]?.(); } catch { continue; }
    if (svc) services.push(svc);
  }
  for (const svc of services) {
    for (const name of ['getCookies', 'getCookie', 'getCookieString']) {
      let fn;
      try { fn = svc[name]; } catch { continue; }
      if (typeof fn !== 'function') continue;
      let value;
      try { value = await fn.call(svc, domain); } catch { continue; }
      if (typeof value === 'string' && value.includes('=')) return value;
      if (value && typeof value === 'object' && !Array.isArray(value)) {
        const pairs = Object.entries(value).filter(([, v]) => typeof v === 'string' && v);
        if (pairs.length) return pairs.map(([k, v]) => `${k}=${v}`).join('; ');
      }
    }
  }
  return '';
}

// QQ 空间的 g_tk：由 p_skey（没有就用 skey）按 djb2 变体滚出来，取低 31 位。
function cookiePick(cookie, name) {
  const match = new RegExp(`(?:^|;\\s*)${name}=([^;]+)`).exec(cookie);
  return match ? decodeURIComponent(match[1]) : '';
}

function gtkOf(cookie) {
  const skey = cookiePick(cookie, 'p_skey') || cookiePick(cookie, 'skey');
  if (!skey) return 0;
  let hash = 5381;
  for (let i = 0; i < skey.length; i++) hash += (hash << 5) + skey.charCodeAt(i);
  return hash & 0x7fffffff;
}

// 只允许读 RustQQ 安装目录里的图片，避免这个动作变成任意文件读取。
function readQzoneImage(file) {
  const fs = require('node:fs');
  const path = require('node:path');
  const root = path.resolve(__dirname, '..');
  const full = path.resolve(file);
  if (!full.toLowerCase().startsWith(root.toLowerCase() + path.sep)) throw fail('空间图片只能读取 RustQQ 目录内的文件', 1404);
  const ext = path.extname(full).toLowerCase();
  if (!['.png', '.jpg', '.jpeg', '.webp'].includes(ext)) throw fail('空间图片只支持 PNG/JPG/WEBP', 1404);
  let stat;
  try { stat = fs.statSync(full); } catch { throw fail('空间图片不存在', 1404); }
  if (!stat.isFile() || stat.size <= 0) throw fail('空间图片为空或不是文件', 1404);
  if (stat.size > 10 * 1024 * 1024) throw fail('空间图片超过 10MB', 1404);
  return { filename: path.basename(full), data: fs.readFileSync(full).toString('base64') };
}

// 上传一张图到 QQ 空间图床；返回 richval / pic_bo，发布说说时要用。
function qzoneUploadImage(uin, cookie, image) {
  const skey = cookiePick(cookie, 'skey') || cookiePick(cookie, 'p_skey');
  const pskey = cookiePick(cookie, 'p_skey') || cookiePick(cookie, 'skey');
  const uploadUrl = `https://up.qzone.qq.com/cgi-bin/upload/cgi_upload_image?g_tk=${gtkOf(cookie)}`;
  const body = new URLSearchParams({
    filename: image.filename, uin, skey, zzpaneluin: uin, p_uin: uin, p_skey: pskey,
    qzonetoken: '', uploadtype: '1', albumtype: '7', exttype: '0', refer: 'shuoshuo',
    output_type: 'json', charset: 'utf-8', output_charset: 'utf-8', upload_hd: '1',
    hd_width: '2048', hd_height: '10000', hd_quality: '96',
    backUrls: 'http://upbak.photo.qzone.qq.com/cgi-bin/upload/cgi_upload_image,http://119.147.64.75/cgi-bin/upload/cgi_upload_image',
    url: uploadUrl, base64: '1', picfile: image.data,
    qzreferrer: `https://user.qzone.qq.com/${uin}`,
  }).toString();
  return new Promise((resolve, reject) => {
    const req = require('node:https').request(uploadUrl, {
      method: 'POST',
      headers: {
        'Content-Type': 'application/x-www-form-urlencoded',
        'Content-Length': Buffer.byteLength(body),
        Cookie: cookie,
        Referer: `https://user.qzone.qq.com/${uin}`,
        Origin: 'https://user.qzone.qq.com',
        'User-Agent': 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0 Safari/537.36',
      },
      timeout: 30000,
    }, res => {
      const chunks = [];
      res.on('data', chunk => chunks.push(chunk));
      res.on('end', () => resolve({ status: res.statusCode, text: Buffer.concat(chunks).toString('utf8') }));
    });
    req.on('timeout', () => req.destroy(new Error('QQ 空间上传图片超时')));
    req.on('error', reject);
    req.end(body);
  });
}

function picBoOf(url) {
  const match = /[?&]bo=([^&#]+)/.exec(String(url || ''));
  return match ? decodeURIComponent(match[1].split('!!')[0]) : '';
}

// 把上传响应转成发布参数；和空间网页端用的 richval 格式保持一致。
function qzonePhotoFromUpload(raw) {
  const body = String(raw).trim().replace(/^_Callback\(/, '').replace(/\);?$/, '');
  let parsed;
  try { parsed = JSON.parse(body); } catch { throw qzoneFail('上传图片', '返回无法解析：' + body.slice(0, 120)); }
  const code = Number(parsed.ret ?? parsed.code ?? parsed.subcode ?? 0);
  if (code !== 0) throw qzoneFail('上传图片', parsed.message ?? parsed.msg ?? `code=${code}`);
  let data = parsed.data && typeof parsed.data === 'object' ? parsed.data : parsed;
  if (data.data && typeof data.data === 'object' && !data.albumid && !data.albumId) data = data.data;
  const albumid = String(data.albumid ?? data.albumId ?? '');
  const lloc = String(data.lloc ?? data.LLoc ?? '');
  const sloc = String(data.sloc ?? data.SLoc ?? '');
  if (!albumid || !lloc || !sloc) throw qzoneFail('上传图片', '返回缺少 albumid/lloc/sloc');
  const type = String(data.type ?? '1');
  const height = String(data.height ?? data.h ?? 0);
  const width = String(data.width ?? data.w ?? 0);
  const url = String(data.url ?? data.origin_url ?? data.originUrl ?? data.pre ?? '');
  const picBo = String(data.pic_bo ?? data.picBo ?? picBoOf(url));
  return { richval: `,${albumid},${lloc},${sloc},${type},${height},${width},,${height},${width}`, pic_bo: picBo };
}

// 发表说说（老 cgi：emotion_cgi_publish_v6）。返回 QQ 空间原始响应文本。
function qzonePublish(uin, cookie, content, photos = []) {
  const fields = {
    syn_tweet_verson: '1', paramstr: '1', who: '1', con: content, feedversion: '1', ver: '1',
    ugc_right: '1', to_sign: '0', hostuin: uin, code_version: '1', format: 'json',
    qzreferrer: `https://user.qzone.qq.com/${uin}`,
  };
  if (photos.length) {
    Object.assign(fields, {
      richval: photos.map(photo => photo.richval).join('\t'),
      pic_bo: photos.map(photo => photo.pic_bo).filter(Boolean).join(','),
      richtype: '1', subrichtype: '1', pic_template: '',
    });
  }
  const body = new URLSearchParams(fields).toString();
  const url = `https://user.qzone.qq.com/proxy/domain/taotao.qzone.qq.com/cgi-bin/emotion_cgi_publish_v6?g_tk=${gtkOf(cookie)}`;
  return new Promise((resolve, reject) => {
    const req = require('node:https').request(url, {
      method: 'POST',
      headers: {
        'Content-Type': 'application/x-www-form-urlencoded',
        'Content-Length': Buffer.byteLength(body),
        Cookie: cookie,
        Referer: `https://user.qzone.qq.com/${uin}`,
        'User-Agent': 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0 Safari/537.36',
      },
      timeout: 15000,
    }, res => {
      const chunks = [];
      res.on('data', chunk => chunks.push(chunk));
      res.on('end', () => resolve({ status: res.statusCode, text: Buffer.concat(chunks).toString('utf8') }));
    });
    req.on('timeout', () => req.destroy(new Error('QQ 空间请求超时')));
    req.on('error', reject);
    req.end(body);
  });
}

// QQ 空间回的是 _Callback({...}) 或裸 JSON；code=0 才算发出去。
function qzoneResult(raw) {
  const body = String(raw).trim().replace(/^_Callback\(/, '').replace(/\);?$/, '');
  let data;
  try { data = JSON.parse(body); } catch { return { ok: false, message: 'QQ 空间返回无法解析：' + body.slice(0, 120) }; }
  const code = Number(data.code ?? data.ret ?? data.subcode ?? -1);
  if (code === 0) return { ok: true, tid: String(data.tid ?? '') };
  return { ok: false, message: String(data.message ?? data.msg ?? `code=${code}`) };
}

// 老 CGI 的登录失效统一是 -3000「请先登录空间」，顺手给一句能照做的提示。
function qzoneFail(what, message) {
  const raw = String(message ?? '');
  const hint = /请先登录|未登录|not login|-3000/i.test(raw)
    ? '（空间登录态过期，去设置页「扫码登录空间」重新扫一次）'
    : '';
  return fail(`QQ 空间拒绝${what}：${raw}${hint}`, 1500);
}

// 空间老 CGI 的通用请求。path 可以自带查询串，g_tk 会自动接在后面。
function qzoneRequest(uin, cookie, method, path, body) {
  const join = path.includes('?') ? '&' : '?';
  const url = `https://user.qzone.qq.com/proxy/domain/${path}${join}g_tk=${gtkOf(cookie)}`;
  const data = body ? new URLSearchParams(body).toString() : null;
  return new Promise((resolve, reject) => {
    const headers = {
      Cookie: cookie,
      Referer: `https://user.qzone.qq.com/${uin}`,
      'User-Agent': 'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0 Safari/537.36',
    };
    if (data) {
      headers['Content-Type'] = 'application/x-www-form-urlencoded';
      headers['Content-Length'] = Buffer.byteLength(data);
    }
    const req = require('node:https').request(url, { method, headers, timeout: 15000 }, res => {
      const chunks = [];
      res.on('data', chunk => chunks.push(chunk));
      res.on('end', () => resolve({ status: res.statusCode, text: Buffer.concat(chunks).toString('utf8') }));
    });
    req.on('timeout', () => req.destroy(new Error('QQ 空间请求超时')));
    req.on('error', reject);
    req.end(data ?? undefined);
  });
}

// 取自己空间最近一条说说的 tid（body 里的 msglist 按时间倒序）。
async function qzoneLatestTid(uin, cookie) {
  const query = new URLSearchParams({
    uin, ftype: '0', sort: '0', pos: '0', num: '1', replynum: '0',
    callback: '_preloadCallback', code_version: '1', format: 'jsonp', need_private_comment: '0',
  }).toString();
  const res = await qzoneRequest(uin, cookie, 'GET', 'taotao.qzone.qq.com/cgi-bin/emotion_cgi_msglist_v6?' + query);
  const body = String(res.text).trim().replace(/^_preloadCallback\(/, '').replace(/\);?$/, '');
  let data;
  try { data = JSON.parse(body); } catch { throw fail('QQ 空间返回无法解析', 1500); }
  if (Number(data.code ?? -1) !== 0) throw fail(`QQ 空间拒绝读取说说列表：${data.message ?? data.msg ?? data.code}`, 1500);
  const list = Array.isArray(data.msglist) ? data.msglist : [];
  const tid = list.length ? String(list[0].tid ?? '') : '';
  if (!tid) throw fail('空间里一条说说都没有，没有可操作的 tid', 1404);
  return tid;
}

// 删说说：emotion_cgi_del_v6。
async function qzoneDelete(uin, cookie, tid) {
  const id = tid || await qzoneLatestTid(uin, cookie);
  const res = await qzoneRequest(uin, cookie, 'POST', 'taotao.qzone.qq.com/cgi-bin/emotion_cgi_del_v6', {
    uin, hostUin: '0', format: 'json', tid: id, qzreferrer: `https://user.qzone.qq.com/${uin}`,
  });
  return { tid: id, raw: res.text };
}

// 评论说说：emotion_cgi_comment_v6。
async function qzoneComment(uin, cookie, tid, content) {
  const id = tid || await qzoneLatestTid(uin, cookie);
  const res = await qzoneRequest(uin, cookie, 'POST', 'taotao.qzone.qq.com/cgi-bin/emotion_cgi_comment_v6', {
    uin, hostUin: '0', format: 'fs', platformid: '50', ref: '0', content,
    qzreferrer: `https://user.qzone.qq.com/${uin}`, topicId: id, feedsType: '100', inifFeedType: '0', richContent: '',
  });
  return { tid: id, raw: res.text };
}

// 转发说说：emotion_cgi_forward_v6。
async function qzoneForward(uin, cookie, tid, content) {
  const id = tid || await qzoneLatestTid(uin, cookie);
  const res = await qzoneRequest(uin, cookie, 'POST', 'taotao.qzone.qq.com/cgi-bin/emotion_cgi_forward_v6', {
    uin, hostUin: '0', format: 'json', tid: id, content, reason: '',
    qzreferrer: `https://user.qzone.qq.com/${uin}`,
  });
  return { tid: id, raw: res.text };
}

async function run(action, ctx) {
  const { session, ensure } = ctx;
  const groups = () => session.getGroupService();
  const members = async (group, force) => {
    const result = outcome(await groups().getAllMemberList(group, force), '获取群成员');
    const infos = result?.result?.infos;
    if (!(infos instanceof Map)) throw fail('群成员列表结构未适配', 1500);
    ensure();
    return [...infos.values()].filter(info => info && !info.isDelete);
  };
  // 空间动作公共前置：拿到自己的 uin 和可用登录态，缺一个就明确报错。
  const qzoneAuth = async () => {
    const uin = String(ctx.self?.uin ?? '');
    if (!/^\d+$/.test(uin)) throw fail('拿不到机器人自己的 QQ 号，未发送', 1500);
    const cookie = savedCookie() || await domainCookies(session, 'qzone.qq.com');
    ensure();
    if (!cookie) throw fail('拿不到 QQ 空间登录态（cookie 为空），未发送', 1500);
    if (!gtkOf(cookie)) throw fail('cookie 里没有 p_skey / skey，算不出 g_tk，未发送', 1500);
    return { uin, cookie };
  };
  switch (action.kind) {
    case 'group_kick': {
      const uid = await ctx.memberUid(action.group, action.user);
      ensure();
      outcome(await groups().kickMember(action.group, [uid], action.refuse, ''), '踢出成员');
      return null;
    }
    case 'group_ban': {
      const uid = await ctx.memberUid(action.group, action.user);
      ensure();
      outcome(await groups().setMemberShutUp(action.group, [{ uid, timeStamp: action.duration }]), '禁言');
      return null;
    }
    case 'group_whole_ban': outcome(await groups().setGroupShutUp(action.group, action.enable), '全员禁言'); return null;
    case 'group_admin': {
      const uid = await ctx.memberUid(action.group, action.user);
      ensure();
      outcome(await groups().modifyMemberRole(action.group, uid, action.enable ? 3 : 2), '设置管理员');
      return null;
    }
    case 'group_card': {
      const uid = await ctx.memberUid(action.group, action.user);
      ensure();
      outcome(await groups().modifyMemberCardName(action.group, uid, action.card), '修改群名片');
      return null;
    }
    case 'group_name': outcome(await groups().modifyGroupName(action.group, action.name, false), '修改群名'); return null;
    case 'group_leave':
      if (action.dismiss) outcome(await groups().destroyGroup(action.group), '解散群');
      else if (typeof groups().quitGroupV2 === 'function') outcome(await groups().quitGroupV2({ groupCode: action.group, needDeleteLocalMsg: false }), '退群');
      else outcome(await groups().quitGroup(action.group), '退群');
      return null;
    case 'group_request':
      outcome(await groups().operateSysNotify(false, { operateType: action.approve ? 1 : 2,
        targetMsg: { seq: action.seq, type: action.type, groupCode: action.group, postscript: action.reason || ' ' } }), '处理入群申请');
      return null;
    case 'friend_request':
      outcome(await session.getBuddyService().approvalFriendRequest({ friendUid: action.uid, reqTime: action.reqTime, accept: action.approve }), '处理好友申请');
      return null;
    case 'delete_msg':
      outcome(await session.getMsgService().recallMsg({ chatType: action.ref.chatType, peerUid: action.ref.peerUid, guildId: '0' }, [action.ref.msgId]), '撤回消息');
      return null;
    case 'emoji_like': {
      // A reaction is addressed by the message's sequence number, which only QQ's own record of the message has. Ids below 1000 are QQ faces
      // (type 1), longer ones are emoji code points (type 2).
      const peer = { chatType: action.ref.chatType, peerUid: action.ref.peerUid, guildId: '' };
      const service = session.getMsgService();
      const found = (await service.getMsgsByMsgId(peer, [action.ref.msgId]))?.msgList?.find(item => String(item.msgId) === action.ref.msgId);
      ensure();
      if (!found || !/^\d+$/.test(String(found.msgSeq ?? ''))) throw fail('消息在 QQ 本地记录中找不到', 1404);
      outcome(await service.setMsgEmojiLikes(peer, String(found.msgSeq), action.emoji, action.emoji.length > 3 ? '2' : '1', action.set), '表情回应');
      ensure();
      return null;
    }
    case 'send_like': {
      const uid = await ctx.uidFor(action.user);
      ensure();
      outcome(await session.getProfileLikeService().setBuddyProfileLike({ friendUid: uid, sourceId: 71, doLikeCount: action.times, doLikeTollCount: 0 }), '点赞');
      return null;
    }
    case 'qzone_publish': {
      const { uin, cookie } = await qzoneAuth();
      const photos = [];
      for (const file of action.images) {
        const uploaded = await qzoneUploadImage(uin, cookie, readQzoneImage(file));
        ensure();
        photos.push(qzonePhotoFromUpload(uploaded.text));
      }
      const res = await qzonePublish(uin, cookie, action.content, photos);
      ensure();
      const parsed = qzoneResult(res.text);
      if (!parsed.ok) throw qzoneFail('发布', parsed.message);
      return { ...parsed, images: photos.length };
    }
    case 'qzone_delete': {
      const { uin, cookie } = await qzoneAuth();
      const res = await qzoneDelete(uin, cookie, action.tid);
      ensure();
      const parsed = qzoneResult(res.raw);
      if (!parsed.ok) throw qzoneFail('删除', parsed.message);
      return { tid: res.tid };
    }
    case 'qzone_comment': {
      const { uin, cookie } = await qzoneAuth();
      const res = await qzoneComment(uin, cookie, action.tid, action.content);
      ensure();
      const parsed = qzoneResult(res.raw);
      if (!parsed.ok) throw qzoneFail('评论', parsed.message);
      return { tid: res.tid };
    }
    case 'qzone_forward': {
      const { uin, cookie } = await qzoneAuth();
      const res = await qzoneForward(uin, cookie, action.tid, action.content);
      ensure();
      const parsed = qzoneResult(res.raw);
      if (!parsed.ok) throw qzoneFail('转发', parsed.message);
      return { tid: res.tid };
    }
    case 'friend_list': return ctx.friendList();
    case 'group_list': return (await ctx.groupList(true)).map(groupOf);
    case 'group_info': {
      const item = (await ctx.groupList(false)).find(value => String(value.groupCode) === action.group);
      if (!item) throw fail('没有找到这个群', 1404);
      return groupOf(item);
    }
    case 'group_member_list': {
      let list = await members(action.group, false);
      if (!list.length) list = await members(action.group, true);
      return list.map(info => memberOf(action.group, info));
    }
    case 'group_member_info': {
      let info = (await members(action.group, false)).find(value => String(value.uin) === action.user);
      if (!info) info = (await members(action.group, true)).find(value => String(value.uin) === action.user);
      if (!info) throw fail('没有找到这个群成员', 1404);
      return memberOf(action.group, info);
    }
    case 'stranger_info': {
      const result = outcome(await session.getProfileService().getUserDetailInfoByUin(action.user), '获取用户资料');
      ensure();
      if (!result?.detail || typeof result.detail !== 'object') throw fail('没有找到这个用户', 1404);
      const stranger = strangerOf(action.user, result.detail);
      // QQ answers an unregistered number with an empty record instead of an error; every real account has a nickname.
      if (!stranger.nickname) throw fail('没有找到这个用户', 1404);
      return stranger;
    }
    default: throw fail('尚未支持动作: ' + action.kind, 1404);
  }
}

module.exports = { validate, run, kinds, groupOf, memberOf, GROUP_REQUEST, FRIEND_REQUEST };
