//! 法人買超均價：近 N 個交易日法人淨買超（或淨賣超）那些天的成交均價，以淨買賣張數加權。
//!
//! 只有每日的淨買賣超，沒有法人實際成交價，所以用當日成交均價（成交金額 ÷ 成交股數）近似；
//! 價格沒有還原除權息。

/// 一個交易日某類法人的淨買賣超與當日成交均價。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlowDay {
    /// 淨買賣超股數（正為買超）。
    pub net_shares: i64,
    /// 當日成交均價（元）；沒有成交時為 `None`。
    pub average_price: Option<f64>,
}

/// 一個區間的法人成本統計。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlowCost {
    /// 實際涵蓋的交易日數（資料不足時少於要求的天數）。
    pub days: usize,
    /// 區間淨買賣超股數。
    pub net_shares: i64,
    /// 淨買超的天數。
    pub buy_days: usize,
    /// 淨賣超的天數。
    pub sell_days: usize,
    /// 淨買超那些天的買超股數合計。
    pub buy_shares: i64,
    /// 淨買超那些天的均價（依買超股數加權）；沒有買超日為 `None`。
    pub buy_price: Option<f64>,
    /// 淨賣超那些天的賣超股數合計（正數）。
    pub sell_shares: i64,
    /// 淨賣超那些天的均價（依賣超股數加權）。
    pub sell_price: Option<f64>,
}

/// 統計 `days`（由新到舊）最近 `window` 天的法人成本。
pub fn cost(days: &[FlowDay], window: usize) -> FlowCost {
    let recent = &days[..days.len().min(window)];
    let mut result = FlowCost {
        days: recent.len(),
        net_shares: 0,
        buy_days: 0,
        sell_days: 0,
        buy_shares: 0,
        buy_price: None,
        sell_shares: 0,
        sell_price: None,
    };
    let (mut buy_value, mut buy_priced) = (0.0, 0_i64);
    let (mut sell_value, mut sell_priced) = (0.0, 0_i64);
    for day in recent {
        result.net_shares += day.net_shares;
        match day.net_shares {
            shares if shares > 0 => {
                result.buy_days += 1;
                result.buy_shares += shares;
                if let Some(price) = day.average_price {
                    buy_value += price * shares as f64;
                    buy_priced += shares;
                }
            }
            shares if shares < 0 => {
                result.sell_days += 1;
                result.sell_shares -= shares;
                if let Some(price) = day.average_price {
                    sell_value -= price * shares as f64;
                    sell_priced -= shares;
                }
            }
            _ => {}
        }
    }
    result.buy_price = (buy_priced > 0).then_some(buy_value / buy_priced as f64);
    result.sell_price = (sell_priced > 0).then_some(sell_value / sell_priced as f64);
    result
}

#[cfg(test)]
mod tests;
