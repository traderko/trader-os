"""텔레그램 글 자르기 - 한 메시지 4096자 제한

글자 수로 그냥 자르면(text[:4000]) <b>…</b> 같은 서식 태그 중간이 잘려 텔레그램이 메시지를 통째로 거부함
(parse_mode HTML - "can't parse entities"). 그래서 줄 단위로 자르고, 혹시 열린 채 남은 태그는 닫아 줌.
"""
from __future__ import annotations

import re

LIMIT = 4000
_TAG = re.compile(r"<(/?)(b|i|u|s|code|pre|a)(?:\s[^>]*)?>", re.I)


def cut(text: str, limit: int = LIMIT, more: str = "\n… (길어서 여기까지)") -> str:
    if len(text) <= limit:
        return text
    room = limit - len(more) - 40                        # 닫는 태그 자리
    head = text[:room]
    nl = head.rfind("\n")
    if nl > room // 2:
        head = head[:nl]
    amp = head.rfind("&")                                # &amp; 같은 글자 중간
    if amp != -1 and ";" not in head[amp:]:
        head = head[:amp]
    lt = head.rfind("<")                                 # 태그 중간
    if lt != -1 and ">" not in head[lt:]:
        head = head[:lt]
    stack: list[str] = []
    for m in _TAG.finditer(head):
        name = m.group(2).lower()
        if m.group(1):
            if name in stack:
                while stack and stack.pop() != name:
                    pass
        else:
            stack.append(name)
    return head + "".join(f"</{t}>" for t in reversed(stack)) + more
