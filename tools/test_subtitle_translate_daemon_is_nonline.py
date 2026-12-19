#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""is_nonline 回归样例（案 W536-DX8-1219／站长 2026-12-19 W538 单二亲令随行件）。

覆盖＝①句末冒号整句形制（cue 772 实证＋既往影响面盘点 4 案 6 枚全列）必须上模型；
②正形标签面不得回归：MUSIC:/SONG:/RADIO: 曲目标注、全大写说话人空尾标签、纯 ♪ 符号行、
方括注（E06-1213 定版防御形制）、LABEL 行照判非线；③OK./YES. 系对白例外（DRS-W311）照旧。

跑法：python3 -m unittest discover -s tools -p 'test_subtitle_translate_daemon_*' （仓根）
或直接 python3 tools/test_subtitle_translate_daemon_is_nonline.py
"""
import importlib.util
import json
import os
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location(
    "subtitle_translate_daemon", os.path.join(HERE, "subtitle_translate_daemon.py"))
m = importlib.util.module_from_spec(spec)
spec.loader.exec_module(m)
is_nonline = m.is_nonline


class TestColonWholeSentence(unittest.TestCase):
    """缺陷面（W536-DX8-1219）：句末冒号整句＝对白，必须 False（上模型）。"""

    WHOLE_SENTENCES = [
        # DX8-1219 本案实证 cue 772（zh 曾照抄英文，补译「查一下这几个人的详细背景：」）
        "Run a full background on the following names:",
        # 既往影响面盘点 4 案 6 枚（Dexter.Resurrection S02 已落库件，候站长另裁处置）
        "I got a more important job:",                    # E01 c209
        "The question I have is:",                        # E01 c879
        "But that leaves two others:",                    # E02 c363
        "But I just had a quick question about:",         # E04 c332
        "Rule number two:",                               # E05 c351
        "Rule number three:",                             # E05 c357
        # 形制同源变体
        "Here is the deal:",
        "Wait for it:",
        "- Take note of the following:",
    ]

    def test_whole_sentence_with_trailing_colon_goes_to_model(self):
        for t in self.WHOLE_SENTENCES:
            with self.subTest(t=t):
                self.assertFalse(is_nonline(t), "句末冒号整句被误判非线照留: %r" % t)

    def test_lowercase_prefix_with_content_goes_to_model(self):
        self.assertFalse(is_nonline("Run a full background on the following names: Mia and Tom."))


class TestMusicAndLabelShapes(unittest.TestCase):
    """正形面不得回归：曲目标注/大写说话人/符号行照判非线 True。"""

    NONLINES = [
        '♪ ♪',
        '♪',
        "MUSIC: \"Starburter\" by Foo",
        "SONG: La Vie en rose",
        "RADIO: evening news",
        "JEAN:",                    # 全大写说话人标签，冒号后空＝照留
        "HARRY:",
        "[MUSIC PLAYING]",          # E06-1213 定版 BRACKET 防御形制在位
        "[gunshot]",
        "",
        "...",
        "♪ ♫ * … ！ ？ -",
    ]

    def test_nonline_shapes_preserved(self):
        for t in self.NONLINES:
            with self.subTest(t=t):
                self.assertTrue(is_nonline(t), "正形标签/符号行误上模型: %r" % t)


class TestDialogueExceptions(unittest.TestCase):
    """对白面不得误拦（DRS-W311/IPCRESS-1210 既有判据面）。"""

    DIALOGUES = [
        "OK.", "OK", "OK?", "OK!", "YES.", "NO.",   # DRS-W311 谱系：OK. 系对白非标签
        "JEAN: hello there",                        # 大写说话人＋真词＝上模型
        "HARRY: we need to move. now.",
        "Where is the safe house?",
        "- Sorry, I can't.",
    ]

    def test_dialogues_go_to_model(self):
        for t in self.DIALOGUES:
            with self.subTest(t=t):
                self.assertFalse(is_nonline(t), "对白被误判非线照留: %r" % t)

    def test_music_lexicon_beats_lowercase_prefix_rule(self):
        # 词表首判在案：MUSIC:/SONG: 等标注即使冒号后含小写仍照留（谱系既有语义）
        self.assertTrue(is_nonline("MUSIC: playing softly"))
        self.assertTrue(is_nonline("TV: the news at ten"))


class TestHealthyCountProbe(unittest.TestCase):
    """W543 单三随行（站长准）：/health 探针一行修回归——headers 走 headers= 位。

    旧坑＝Request(u, {..}) 把 headers 误落第二位置参 data → 自炸
    `TypeError can't concat str to bytes`，探针恒返 None（55f6 调档闸无牙）。
    修复面＝headers= 关键字；**探针生效后可触发预检降级**（healthy_count==0 → HEALTH-0_pause）。
    零网络：monkeypatch urlopen。
    """

    def setUp(self):
        self._orig = m.urllib.request.urlopen
        self._orig_hb = m.HB
        import tempfile
        m.HB = os.path.join(tempfile.gettempdir(), "w543_test_hb.jsonl")  # hb 导流，仓面零落笔
        self.captured = {}

    def tearDown(self):
        m.urllib.request.urlopen = self._orig
        m.HB = self._orig_hb

    def _fake_ok(self, payload):
        def fake(req, timeout=None):
            self.captured["req"] = req
            return type("R", (), {"read": lambda self: json.dumps(payload).encode()})()
        m.urllib.request.urlopen = fake

    def test_probe_passes_auth_header_not_data(self):
        self._fake_ok({"healthy_count": 2})
        self.assertEqual(m.healthy_count("KEY123"), 2)
        req = self.captured["req"]
        self.assertEqual(req.get_header("Authorization"), "Bearer KEY123")
        self.assertIsNone(req.data, "headers 又落进 data 位＝坑复落")

    def test_probe_reads_nested_data_shape(self):
        self._fake_ok({"data": {"healthy_count": 0}})
        self.assertEqual(m.healthy_count("K"), 0)  # 0＝55f6 停新批信号面可读

    def test_probe_network_error_returns_none(self):
        def boom(req, timeout=None):
            raise OSError("connection refused")
        m.urllib.request.urlopen = boom
        self.assertIsNone(m.healthy_count("K"))  # 异常吞而不炸、登 hb 归谱系


if __name__ == "__main__":
    unittest.main(verbosity=2)
