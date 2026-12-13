from datetime import datetime
from zoneinfo import ZoneInfo

from sqlalchemy import Column, DateTime, Enum, Integer, String, UniqueConstraint
from sqlalchemy.orm import relationship
from db.base import Base
from mt5.mt5Client import Mt5Client

import enum
from db.types import TZDateTime

class TagType(str, enum.Enum):
    entry = "entry"
    exit = "exit"
    loss = "loss"

class TradeTag(Base):
    __tablename__ = "trade_tags"
    # 같은 이름이라도 종류(진입 · 청산 · 손실)가 다르면 따로 만들 수 있음 (예: '5m장기이평' 진입 근거 · 청산 근거)
    __table_args__ = (UniqueConstraint("name", "type", name="uq_trade_tags_name_type"),)

    id = Column(Integer, primary_key=True)

    name = Column(String)
    type = Column(
        Enum(TagType, name="tag_type"),
        nullable=False
    )

    created_at = Column(
        TZDateTime(timezone=True),
        default=datetime.now(Mt5Client.KOREA_TIMEZONE)
    )

    trades = relationship(
        "TradeTagMap",
        back_populates="tag",
        cascade="all, delete"
    )