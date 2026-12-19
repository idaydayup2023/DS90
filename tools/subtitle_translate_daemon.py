#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""DS90 字幕主翻 daemon 权威母本（version3 仓面唯一真值）。

谱系＝E06-1213 定版（12.12.12 S01E06·站长 W351 正单·W336 全谱系：BD/CHR/DRS 成熟版驱动，
batch10、逐枚留样、真/假败连二停、flock 单锁、led 每批必写、hb 心跳、thinking off=fcc3、
/health 动态调档 55f6、pend 残留终检 12-05 修复）。

权威化令据＝站长 2026-12-19 W538 单二亲令（准 A 案）：
  「DS90 仓新建权威母本——从 E06-1213 定版谱系提公共 daemon 入 DS90/tools/，is_nonline 按
   cue 772 实证修法（前缀含小写＝整句上模型），随行回归样例（句末冒号整句形制＋MUSIC/♪
   正形标签正负例）。」
今后新批一律从本仓面克隆（`CASE<CODE>_*` 配置区逐案改写）；工作区既往 30+ 枚克隆自然收敛、
不批量回改（站长范围闸原文）。公共具改动只经 代码运维 仓内 PR（闸门治理 9bed/97f2）。

本版唯一判据修正＝is_nonline 句末冒号缺陷（案 W536-DX8-1219，字幕线克隆具实证修法照带）：
  旧判据把「整句以冒号结尾」（如 `Run a full background on the following names:`）误当说话人
  标签照留英文；修法＝冒号前缀含小写字母＝整句对白，一律上模型。既往影响面＝4 案 6 枚
  （`logs/W536_nonline句末冒号缺陷_影响面盘点_2026-12-19.md`，Dexter S02 E01/E02/E04/E05
  已落库件，处置候站长另裁，非本 PR 范围）。回归样例＝test_subtitle_translate_daemon_is_nonline.py。

谱系注：BRACKET 括注闸＝E06-1213 定版形制在位（防御形制）；W454-1216 案「SDH 括注照
6894/SEM-W298 判例上模型」系该案特裁（dx7-1216 谱系停用），克隆按案自裁，母本不并入。

模型硬规则（团队 5649/bd9a）：主翻只允许 Qwen3.8-Flash-Next（本机 litellm 127.0.0.1:8888，
模型名逐字）与 translategemma:4b 兜底；并发上限 2；NoRoom/429 即降速当档报站长。
key 实位＝~/ai/litellm/secrets.env 的 QWEN_API_KEY（值勿打印）。8888 进程/配置面各 Bot 勿动
（127.0.0.1:8888 管辖＝保障组，3746）。

用法（每案）：改写「本案配置区」→ 落工作区 tools/ 克隆 →
  `CASE<CODE>_EP=MAIN nohup python3 tools/<case>_translate_daemon_<date>.py &`
"""
import json, os, re, time, fcntl, socket, urllib.request, urllib.error

WS = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
def P(*a): return os.path.join(WS, *a)
URL = os.environ.get('DS90_LITELLM_URL', 'http://127.0.0.1:8888/v1/chat/completions')
HEALTH = os.environ.get('DS90_LITELLM_HEALTH', 'http://127.0.0.1:8888/health')
MODEL = 'Qwen3.8-Flash-Next'  # 白名单逐字（5649），勿改形制
AUTH = ('案代号=<CASE_CODE-站长单号>;主翻Qwen3.8-Flash-Next@8888;'
        'conc<=2;NoRoom/429降速报站长;审校后必回查')

# ───────────────────────── 本案配置区（克隆逐案改写） ─────────────────────────
CASE_CODE = 'MAIN0000'   # 案代号，如 E06-1213 / GA7-1219；env 前缀＝CASE<CODE>_
EPS = {
 'MAIN': dict(src='logs/<case_dir>/<case>_base.srt',   # 归一底（翻译消费字节），抽取腿钉值对榫后填
              sha='<source_sha256>'),                    # 现算禁抄
}
SYSMSG = ('你是美剧《<片名>》(<英文片名>, <年份>，<TMDB 画像一句>) 的字幕译者。下面每行给出一条'
          '英文字幕 en（idx 为行号）。任务：逐行译成简体中文，贴合<语域一句>。译文不得携带 <i>、'
          '</i>、<font>、{\\an8} 等任何 HTML/ASS 样式标签（斜体样式只随英文行）。如出现整行括注'
          '（如 [gunshot]）译成中文括注；人名/地名用通行简体译名全篇统一（<专名表逐字节沿用同季>，'
          '未列低频人名选最常用官方译法禁止同片多形）。每行输出一条 JSON：{"i":行号,"zh":"译文"}。'
          '只输出 JSON 行，无其它文本。')
# 追加铁规按案在此逐条并入 SYSMSG（分人符保留／禁合并邻条／zh 必含中文等，照近期案卷）。
D = 'logs/<case_dir>'          # 写面＝仅本案目录；库面零碰
RUNNER = 'master/1219'         # led.runner 署名，克隆换名
BATCH = int(os.environ.get('CASE%s_BATCH' % CASE_CODE, '10'))
# ───────────────────────── 以下谱系骨架，非经仓内 PR 勿动 ─────────────────────────

EP = os.environ.get('CASE%s_EP' % CASE_CODE, 'MAIN')
CFG = EPS.get(EP, {})
SRC = P(CFG.get('src', ''))
OUT = P('%s/zh_%s.jsonl' % (D, EP))
HB  = P('%s/hb_%s.jsonl' % (D, EP))
LED = P('%s/led_%s.jsonl' % (D, EP))
LOCKF = P('tmp/%s_%s.lock' % (CASE_CODE.lower(), EP))
IDLE_T, IDLE_T_RETRY, MAX_ATTEMPT = 90, 180, 3
FALSE_STREAK_STOP, HALT_TRUE = 2, 2

class TrueFail(Exception): pass
class FalseFail(Exception): pass
T0 = None

def sha256(p):
    import hashlib
    return hashlib.sha256(open(p, 'rb').read()).hexdigest()

def load_key():
    for l in open(os.path.expanduser('~/ai/litellm/secrets.env')):
        s = l.strip()
        if s.startswith('export '): s = s[7:].lstrip()
        if s.startswith('QWEN_API_KEY='): return s.split('=', 1)[1].strip().strip('"\'')
    raise SystemExit('no key')

def hb(ev, **kw):
    open(HB, 'a').write(json.dumps(dict(ts=time.strftime('%H:%M:%S'), ev=ev,
                                        req_ts=round(time.time(), 3), **kw), ensure_ascii=False) + '\n')

def healthy_count(key):
    # 站长 W543 单三准（12-19）：headers 必走 headers= 位——旧形制把 dict 误落第二位置参 data，
    # 探针自炸 TypeError can't concat str to bytes（E07/GA 两卷照登 4+8+13 笔）恒返 None。
    # **行为变更**：修复后探针真实生效——litellm healthy_count==0 时可触发 55f6 预检降级
    # （HEALTH-0_pause 停新批、在途不 kill），供追溯。
    try:
        req = urllib.request.Request(HEALTH, headers={'Authorization': 'Bearer ' + key})
        d = json.loads(urllib.request.urlopen(req, timeout=10).read())
        return d.get('healthy_count', d.get('data', {}).get('healthy_count'))
    except Exception as e:
        hb('health-probe-err', err=repr(e)[:120]); return None

def parse_en():
    got = sha256(SRC)
    if got != CFG.get('sha'):
        hb('SRC-SHA-MISMATCH_stop', disk=got, pin=CFG.get('sha')); raise SystemExit(3)
    txt = open(SRC, encoding='utf-8-sig').read().replace('\r\n', '\n')
    cues = []
    for b in re.split(r'\n\s*\n', txt.strip()):
        ls = [l for l in b.splitlines() if l.strip()]
        if len(ls) < 3 or not ls[0].strip().isdigit(): continue
        m = re.match(r'(\d+):(\d+):(\d+)[,.](\d+)\s*-->\s*(\d+):(\d+):(\d+)[,.](\d+)', ls[1])
        st = int(m.group(1))*3600 + int(m.group(2))*60 + int(m.group(3)) + int(m.group(4))/1000
        cues.append(dict(i=int(ls[0]), t0=st, en=' '.join(x.strip() for x in ls[2:])))
    return cues

NONLINE = re.compile(r'^[\s♪♫*…\.。!?！？\-]*$')
LABEL = re.compile(r'^[A-Z][A-Z0-9 .,\'"!?()\-:]*$')
BRACKET = re.compile(r'^\[[^\]]*\]$')  # DRS-W311 正字谱系照带：只认方括号（E06-1213 定版防御形制）
def is_nonline(t):
    t = t.strip()
    if not t: return True
    if NONLINE.match(t): return True
    if BRACKET.match(t): return True
    if LABEL.match(t) and not re.search(r'[a-z]', t) and t.strip() not in ('OK.', 'OK', 'OK?', 'OK!', 'YES.', 'NO.'): return True  # DRS-W311 谱系：OK. 系对白非标签
    # 说话人前缀行：仅 MUSIC:/SONG: 等曲目标注算非对白；人名说话人（JEAN:/HARRY: 等）
    # 冒号后含真词（小写字母）＝真对话，必须上模型（12-10 自检自纠，IPCRESS-1210）
    mm = re.match(r'^([A-Za-z][A-Za-z .\'\-]*):(.*)$', t)
    if mm:
        if mm.group(1).strip().upper().split()[0] in ('MUSIC','SONG','RADIO','TELEVISION','TV','SINGER','THEME','PLAYING','RECORDING'):
            return True
        # W536-DX8-1219 自纠：句末冒号（"…on the following names:"）曾被误当说话人标签照留英文。
        # 标签前缀须全大写（人名/曲目标注形制）；前缀含小写字母＝整句对白，一律上模型。
        if re.search(r'[a-z]', mm.group(1)): return False
        if re.search(r'[a-z]', mm.group(2)): return False
        return True
    return False

def body(key, rows):
    user = '\n'.join(json.dumps({'i': r['i'], 'en': r['en']}, ensure_ascii=False) for r in rows)
    return urllib.request.Request(URL, json.dumps({
        'model': MODEL, 'messages': [{'role': 'system', 'content': SYSMSG},
                                     {'role': 'user', 'content': user}],
        'max_tokens': 12000, 'temperature': 0.3, 'stream': True,
        'chat_template_kwargs': {'enable_thinking': False}}).encode(),
        {'Authorization': 'Bearer ' + key, 'Content-Type': 'application/json'})

def ask(key, rows, idle_t=IDLE_T):
    try:
        resp = urllib.request.urlopen(body(key, rows), timeout=idle_t)
    except urllib.error.HTTPError as e:
        b = ''
        try: b = e.read().decode('utf-8', 'replace')[:800]
        except Exception: pass
        raise FalseFail('HTTP %d %s | %s' % (e.code, e.reason, b))
    except (urllib.error.URLError, socket.timeout, TimeoutError, OSError) as e:
        raise TrueFail(repr(e))
    content, finish, usage, nbytes, chunks, rb = '', None, {}, 0, 0, 0
    try:
        for raw in resp:
            nbytes += len(raw); chunks += 1
            line = raw.decode('utf-8', 'replace').strip()
            if not line.startswith('data:'): continue
            data = line[5:].strip()
            if data == '[DONE]': break
            try: d = json.loads(data)
            except Exception: continue
            if d.get('usage'): usage = d['usage']
            ch = (d.get('choices') or [{}])[0]
            if ch.get('finish_reason'): finish = ch['finish_reason']
            dl = ch.get('delta') or {}
            content += dl.get('content') or ''
            rb += len(dl.get('reasoning_content') or '')
    except (urllib.error.URLError, socket.timeout, TimeoutError, OSError) as e:
        hb('stream-interrupted(假败)', err=repr(e)[:160], bytes=nbytes, chunks=chunks, reasoning_bytes=rb)
        raise FalseFail('%r bytes=%d chunks=%d' % (e, nbytes, chunks))
    finally:
        try: resp.close()
        except Exception: pass
    return content, finish, usage, nbytes, chunks, rb

def parse(content, want):
    got = {}; cands = []
    for l in content.splitlines():
        s = l.strip().strip('`').rstrip(',').strip()
        if s.startswith('{'): cands.append(s)
    try:
        arr = json.loads(content.strip().strip('`').removeprefix('json').strip())
        if isinstance(arr, list): cands += [json.dumps(x, ensure_ascii=False) for x in arr if isinstance(x, dict)]
    except Exception: pass
    for s in cands:
        try:
            d = json.loads(s)
            i = d.get('i', d.get('idx')); z = d.get('zh', d.get('译文'))
            if isinstance(i, int) and isinstance(z, str): got[i] = z
        except Exception: pass
    return {i: got[i] for i in want if i in got}

def raw_write(first, tag, content):
    p = P('%s/raw_%s_%d_%s_%s.txt' % (D, EP, first, tag, time.strftime('%H%M%S')))
    open(p, 'w', encoding='utf-8').write(content)
    return os.path.basename(p)

def run(key, rows, batch_size=BATCH):
    done = set()
    if os.path.exists(OUT):
        for l in open(OUT, encoding='utf-8'):
            if l.strip(): done.add(json.loads(l)['i'])
    pend = [r for r in rows if r['i'] not in done]
    hb('start', ep=EP, total=len(rows), resumed=len(done), pend=len(pend), batch=batch_size, src_sha=CFG.get('sha', '')[:16])
    halt = false_streak = good = bad = n_since_hc = 0
    i = 0
    while i < len(pend):
        n_since_hc += 1
        if n_since_hc >= 10:
            hc = healthy_count(key); n_since_hc = 0
            hb('health', healthy_count=hc)
            if hc == 0:
                hb('HEALTH-0_pause(55f6:==0停新批,在途不kill)', done=len(done)); return False
        batch = pend[i:i + batch_size]; i += batch_size
        want = [r['i'] for r in batch]
        t0 = time.time(); parsed = {}; usage = {}; fr = None; rb = 0; last_fail = None
        for attempt in range(1, MAX_ATTEMPT + 1):
            try:
                content, fr, usage, nbytes, chunks, rb = ask(key, batch, IDLE_T if attempt == 1 else IDLE_T_RETRY)
                parsed = parse(content, want)
                sp = raw_write(want[0], 'b%d_ok%d' % (attempt, good), content) if attempt <= 2 or not parsed else None
                if len(parsed) == len(want):
                    hb('batch_ok', batch=want[0], n=len(want), attempt=attempt, finish=fr, usage=usage,
                       chunks=chunks, reasoning_bytes=rb, raw_sample=sp)
                    break
                hb('partial', batch=want[0], got=len(parsed), want=len(want), attempt=attempt, finish=fr,
                   bytes=nbytes, chunks=chunks, reasoning_bytes=rb, raw_sample=sp, reply_head=content[:120])
                last_fail = None
            except TrueFail as e:
                parsed = {}; last_fail = 'true'
                sp = raw_write(want[0], 'truefail', repr(e))
                hb('truefail', batch=want[0], attempt=attempt, err=str(e)[:180], raw_sample=sp)
            except FalseFail as e:
                parsed = {}; last_fail = 'false'
                sp = raw_write(want[0], 'falsefail', str(e))
                hb('falsefail-retry', batch=want[0], attempt=attempt, err=str(e)[:180], raw_sample=sp)
                if '429' in str(e) or 'NoRoom' in str(e):
                    hb('NoRoom-429_降速30s报面', batch=want[0])
            time.sleep(30 if (last_fail == 'false' and ('429' in str(parsed) or 'NoRoom' in str(parsed))) else 3)
        dur = round(time.time() - t0, 1)
        if len(parsed) != len(want):
            bad += 1
            if last_fail == 'true':
                halt += 1; false_streak = 0
                hb('batch_incomplete', batch=want[0], kind='truefail', halt_count=halt)
                if halt >= HALT_TRUE: hb('CHANNEL-HALT_stop(真败连二)', last_batch=want[0]); return False
            else:
                false_streak += 1; halt = 0
                hb('batch_incomplete', batch=want[0], kind='falsefail', false_streak=false_streak)
                if false_streak >= FALSE_STREAK_STOP:
                    hb('FALSEFAIL-STREAK_stop(假败连二)', last_batch=want[0]); return False
            if good == 0 and bad >= 3: hb('HEAD3-LOW_stop'); return False
            continue
        halt = false_streak = 0; good += 1
        with open(OUT, 'a', encoding='utf-8') as f:
            for j in want: f.write(json.dumps({'i': j, 'zh': parsed[j]}, ensure_ascii=False) + '\n')
        open(LED, 'a', encoding='utf-8').write(json.dumps({
            'ts': time.strftime('%Y-%m-%dT%H:%M:%S'), 'ep': EP, 'batch_first_i': want[0], 'n': len(want),
            'finish_reason': fr, 'dur_s': dur, 'parsed': len(parsed), 'expected': len(want),
            'src_sha': CFG.get('sha', '')[:16], 'runner': RUNNER, 'auth': AUTH}, ensure_ascii=False) + '\n')
        if good % 10 == 0:
            hb('progress', done=len(done) + good * batch_size, pend_left=len(pend) - i,
               eta_min=round((len(pend) - i) / batch_size * max(dur, 1) / 60, 1))
    # 完整性终检（12-05 缺陷修复：partial 三连批不落盘曾致 EP-DONE 谎报齐）
    done2 = set()
    for l in open(OUT, encoding='utf-8'):
        if l.strip(): done2.add(json.loads(l)['i'])
    leftover = [r['i'] for r in rows if r['i'] not in done2]
    if leftover:
        hb('INCOMPLETE-LEFTOVER', ep=EP, missing=leftover[:20], n=len(leftover))
        return False
    hb('EP-DONE', ep=EP, wall_min=round((time.time() - T0) / 60, 1), complete=len(rows))
    return True

if __name__ == '__main__':
    import sys, signal
    assert EP in EPS and CFG.get('sha', '').isalnum(), '本案配置区未改写（EPS/SYSMSG/D 先填真值）'
    os.makedirs(P(D), exist_ok=True)
    _bl = open(P('%s/boot.log' % D), 'a', buffering=1, encoding='utf-8')
    sys.stdout = _bl; sys.stderr = _bl
    hb('BOOT-%s' % CASE_CODE, pid=os.getpid(), ep=EP, auth=AUTH)
    def _bt(sig, frm): hb('BOOT-TIMEOUT-30s'); os._exit(9)
    signal.signal(signal.SIGALRM, _bt); signal.alarm(30)
    lk = open(LOCKF, 'w')
    try: fcntl.flock(lk, fcntl.LOCK_EX | fcntl.LOCK_NB)
    except BlockingIOError: hb('lock_busy_exit'); raise SystemExit(0)
    T0 = time.time()
    key = load_key()
    cues = parse_en()
    model_rows, nonline = [], {}
    for c in cues:
        if is_nonline(c['en']): nonline[c['i']] = c['en'].strip()
        else: model_rows.append(c)
    open(P('%s/nonline_%s.json' % (D, EP)), 'w', encoding='utf-8').write(
        json.dumps({'nonline': nonline}, ensure_ascii=False, indent=1))
    hb('RUNALL-START', pid=os.getpid(), ep=EP, cues=len(cues), model_rows=len(model_rows),
       nonline=len(nonline), thinking='off', src_sha=CFG.get('sha', '')[:16], auth=AUTH)
    signal.alarm(0)
    ok = run(key, model_rows)
    raise SystemExit(0 if ok else 2)
