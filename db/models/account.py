# app/db/models/account.py

from sqlalchemy import false, true, Boolean, Column, ForeignKey, Integer, String
from sqlalchemy.orm import relationship
from db.base import Base

class Account(Base):
    __tablename__ = "accounts"

    id = Column(Integer, primary_key=True, index=True)

    account_number = Column(String, unique=True, index=True)
    password_encrypted = Column(String)
    broker_id = Column(ForeignKey("brokers.id")) 
    is_default = Column(Boolean, default=False, nullable=False, server_default=false())

    lock_enabled = Column(Boolean, default=False, nullable=False, server_default=true())
    # 보관 - 웹 · 관리 화면 · 텔레그램 · 실시간 현황 목록에서 빠짐 (MT5 도 끔). 거래 기록은 그대로 남음 (꺼내면 다시 보임)
    archived = Column(Boolean, default=False, nullable=False, server_default=false())
    label = Column(String, nullable=True)       # 계좌 이름 (예: 메인 · 골드용) - 목록에서 숫자 대신 알아보기 쉽게

    broker = relationship("Broker", back_populates="accounts")
    trades = relationship("Trade", back_populates="account")