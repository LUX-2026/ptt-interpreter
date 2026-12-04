use super::*;

fn zh(s: &str) -> String {
    normalize(s, ReadingStyle::Cjk)
}
fn en(s: &str) -> String {
    normalize(s, ReadingStyle::Western)
}

#[test]
fn numeric_norm_style_comes_from_number_style_not_language_code() {
    assert_eq!(ReadingStyle::from_number_style("cjk"), ReadingStyle::Cjk);
    assert_eq!(
        ReadingStyle::from_number_style("western"),
        ReadingStyle::Western
    );
    assert_eq!(
        ReadingStyle::from_number_style("???"),
        ReadingStyle::Western
    );
}

#[test]
fn numeric_norm_cjk_integers() {
    assert_eq!(zh("0"), "零");
    assert_eq!(zh("7"), "七");
    assert_eq!(zh("10"), "十");
    assert_eq!(zh("12"), "十二");
    assert_eq!(zh("20"), "二十");
    assert_eq!(zh("101"), "一百零一");
    assert_eq!(zh("110"), "一百一十");
    assert_eq!(zh("1,200"), "一千二百");
    assert_eq!(zh("2005"), "二千零五");
    assert_eq!(zh("10005"), "一万零五");
    assert_eq!(zh("120000"), "十二万");
    assert_eq!(zh("1,200,000"), "一百二十万");
    // 大数量须带千分位；无分隔的 ≥9 位按号码逐位读（见 mobile_and_long_ids 用例）。
    assert_eq!(zh("100,000,000"), "一亿");
    assert_eq!(zh("3.14"), "三点一四");
}

#[test]
fn numeric_norm_cjk_year_date_percent() {
    assert_eq!(zh("2024年3月5日"), "二零二四年三月五日");
    assert_eq!(zh("预计增长50%"), "预计增长百分之五十");
    assert_eq!(zh("增长3.5%"), "增长百分之三点五");
    assert_eq!(zh("2024-03-05开会"), "二零二四年三月五日开会");
    assert_eq!(zh("约3.5万人"), "约三点五万人");
}

#[test]
fn numeric_norm_cjk_currency() {
    assert_eq!(zh("预算$1,200,000"), "预算一百二十万美元");
    assert_eq!(zh("价格¥50"), "价格五十元");
    assert_eq!(zh("花了€3万"), "花了三万欧元");
}

#[test]
fn numeric_norm_cjk_phone_and_range() {
    assert_eq!(zh("电话555-1234"), "电话五五五，一二三四");
    assert_eq!(zh("3-5天"), "三到五天");
    assert_eq!(zh("007"), "零零七", "前导零逐位读");
}

#[test]
fn numeric_norm_western_integers_and_decimals() {
    assert_eq!(en("0"), "zero");
    assert_eq!(en("13"), "thirteen");
    assert_eq!(en("42"), "forty-two");
    assert_eq!(en("100"), "one hundred");
    assert_eq!(en("1,234"), "one thousand two hundred thirty-four");
    assert_eq!(en("1,200,000"), "one million two hundred thousand");
    assert_eq!(en("3.14"), "three point one four");
    assert_eq!(en("1.5 million"), "one point five million");
}

#[test]
fn numeric_norm_western_percent_ordinal_year_date() {
    assert_eq!(en("50%"), "fifty percent");
    assert_eq!(en("the 3rd quarter"), "the third quarter");
    assert_eq!(en("21st"), "twenty-first");
    assert_eq!(en("20th"), "twentieth");
    assert_eq!(en("in 2024"), "in twenty twenty-four");
    assert_eq!(en("since 2005"), "since two thousand five");
    assert_eq!(en("by 1905"), "by nineteen oh five");
    assert_eq!(en("2024-03-05"), "March fifth, twenty twenty-four");
    assert_eq!(en("May 5, 2024"), "May five, twenty twenty-four");
    // 没有年份线索的四位数是数量，不是年份。
    assert_eq!(en("2024 people"), "two thousand twenty-four people");
}

#[test]
fn numeric_norm_western_currency() {
    assert_eq!(en("$1"), "one dollar");
    assert_eq!(en("$3.50"), "three dollars fifty cents");
    assert_eq!(en("$1,200,000"), "one million two hundred thousand dollars");
    assert_eq!(en("$1.2M"), "one point two million dollars");
    assert_eq!(en("$5 million"), "five million dollars");
    assert_eq!(en("£20"), "twenty pounds");
    assert_eq!(en("€2bn"), "two billion euros");
    // 货币缩写只在有货币符号时才认：5m 是 5 米。
    assert_eq!(en("5m"), "five m");
}

#[test]
fn numeric_norm_keeps_model_names_and_codes() {
    assert_eq!(en("Q3 results"), "Q3 results");
    assert_eq!(en("GPT-4 and GPT-40"), "GPT-4 and GPT-40");
    assert_eq!(en("H264 v1.2.3"), "H264 v1.2.3");
    assert_eq!(zh("用Q3数据"), "用Q3数据");
}

#[test]
fn numeric_norm_leaves_plain_text_and_edges_alone() {
    assert_eq!(en("hello, world."), "hello, world.");
    assert_eq!(zh(""), "");
    assert_eq!(zh("没有数字"), "没有数字");
    assert_eq!(en("$"), "$");
    assert_eq!(en("US$ rate"), "US$ rate");
    // 句末小数点不当小数。
    assert_eq!(en("in 2024."), "in twenty twenty-four.");
}

#[test]
fn numeric_norm_overlong_numbers_read_digit_by_digit() {
    assert_eq!(en("1234567890123456"), digits_en("1234567890123456"));
    assert_eq!(
        zh("12345678901234567890"),
        digits_cjk("12345678901234567890")
    );
}

#[test]
fn numeric_norm_unit_hints_only_suggest_never_rewrite() {
    let text = "It is 5 miles away, 10 lbs, 72°F and 60 mph";
    let h = unit_hints(text);
    assert_eq!(h.len(), 4);
    assert_eq!(h[0].from_unit, "mi");
    assert_eq!(h[0].to_unit, "km");
    assert!((h[0].to_value - 8.04672).abs() < 1e-6);
    assert_eq!(h[1].to_unit, "kg");
    assert_eq!(h[2].to_unit, "°C");
    assert!((h[2].to_value - 22.2222).abs() < 1e-3);
    assert_eq!(h[3].to_unit, "km/h");
    assert_eq!(h[0].approx_text(), "≈8.05 km");
    // 朗读文本里不会出现任何换算结果。
    let spoken = en(text);
    assert!(!spoken.contains("km") && !spoken.contains("kg"));
}

#[test]
fn numeric_norm_unit_hints_ignore_ambiguous_and_unknown() {
    assert!(unit_hints("5m of cable").is_empty(), "裸 m 不明确，不提示");
    assert!(unit_hints("3 apples and 4 people").is_empty());
    assert!(unit_hints("Q3 5 miles").len() == 1);
    let h = unit_hints("100°C");
    assert_eq!(h[0].to_unit, "°F");
    assert!((h[0].to_value - 212.0).abs() < 1e-9);
}

#[test]
fn numeric_norm_quantity_range_and_year_range() {
    assert_eq!(zh("1000-2000"), "一千到二千");
    assert_eq!(en("1000-2000"), "one thousand to two thousand");
    assert_eq!(zh("2020-2024年"), "二零二零到二零二四年");
    assert_eq!(en("2020-2024"), "twenty twenty to twenty twenty-four");
    assert_eq!(zh("100-200"), "一百到二百");
}

#[test]
fn numeric_norm_mobile_and_long_ids_read_digit_by_digit() {
    assert_eq!(zh("13812345678"), "一三八一二三四五六七八");
    assert_eq!(en("13812345678"), digits_en("13812345678"));
    assert_eq!(
        zh("账号1234567890123456"),
        "账号一二三四五六七八九零一二三四五六"
    );
    // 带千分位的大整数仍是数量。
    assert_eq!(en("1,200,000,000"), "one billion two hundred million");
}

#[test]
fn numeric_norm_phone_shapes_only() {
    assert_eq!(
        en("415-555-0100"),
        "four one five, five five five, zero one zero zero"
    );
    assert_eq!(zh("010-1234-5678"), "零一零，一二三四，五六七八");
    assert_eq!(zh("电话555-1234"), "电话五五五，一二三四");
    assert_eq!(zh("3-5天"), "三到五天");
}

#[test]
fn numeric_norm_negative_numbers_and_temperature() {
    assert_eq!(en("-5"), "minus five");
    assert_eq!(zh("-5"), "负五");
    assert_eq!(zh("气温-5°C"), "气温负五摄氏度");
    assert_eq!(en("it was -5°C"), "it was minus five degrees Celsius");
    // 字母后的连字符不是负号。
    assert_eq!(en("GPT-4"), "GPT-4");
}

#[test]
fn numeric_norm_year_month_is_read_as_year_month() {
    assert_eq!(zh("2024-10"), "二零二四年十月");
    assert_eq!(en("2024-10"), "October twenty twenty-four");
    // 非月份范围仍是范围。
    assert_eq!(zh("2024-13"), "二千零二十四到十三");
}

#[test]
fn numeric_norm_time_ordinal_and_cents() {
    assert_eq!(en("10:05"), "ten oh five");
    assert_eq!(en("9:30"), "nine thirty");
    assert_eq!(zh("10:05"), "十点零五分");
    assert_eq!(zh("10:30"), "十点三十分");
    assert_eq!(en("101st"), "one hundred first");
    assert_eq!(en("100th"), "one hundredth");
    assert_eq!(en("$1.50"), "one dollar fifty cents");
    assert_eq!(en("$3.50"), "three dollars fifty cents");
}

// ───────────── 票 43：全角/半角数字 ─────────────

#[test]
fn numeric_norm_fullwidth_digits_match_ascii() {
    // 半角与全角必须读成同一结果（票 43 判据）。
    assert_eq!(zh("１２３４５"), zh("12345"));
    assert_eq!(zh("２０２４年３月５日"), zh("2024年3月5日"));
    assert_eq!(zh("２０２４－１０"), zh("2024-10"));
    assert_eq!(zh("１０：０５"), zh("10:05"));
    assert_eq!(en("１３"), en("13"));
    assert_eq!(en("１,２３４"), en("1,234"));
    assert_eq!(zh("１．５万"), zh("1.5万"));
    assert_eq!(zh("３５０８"), "三千五百零八");
    assert_eq!(en("２０２４－０３－０５"), en("2024-03-05"));
    assert_eq!(zh("１００，０００，０００"), "一亿", "全角逗号也是千分位");
}

// ───────────── 票 43：百分比 ─────────────

#[test]
fn numeric_norm_percent_half_and_fullwidth() {
    assert_eq!(zh("3.5%"), "百分之三点五");
    assert_eq!(zh("５０％"), "百分之五十");
    assert_eq!(zh("0.5%"), "百分之零点五");
    assert_eq!(zh("100%"), "百分之一百");
    assert_eq!(en("15%"), "fifteen percent");
    assert_eq!(en("１５％"), "fifteen percent");
    assert_eq!(en("0.5%"), "zero point five percent");
    assert_eq!(en("99.9%"), "ninety-nine point nine percent");
    assert_eq!(zh("增长200%"), "增长百分之二百");
    assert_eq!(en("200% growth"), "two hundred percent growth");
}

// ───────────── 票 43：金额（¥/$） ─────────────

#[test]
fn numeric_norm_currency_yen_and_dollar() {
    assert_eq!(zh("$1,000"), "一千美元");
    assert_eq!(zh("¥1,000"), "一千元");
    assert_eq!(zh("￥200"), "二百元");
    assert_eq!(zh("$0.99"), "零点九九美元");
    assert_eq!(
        zh("预算＄1,200"),
        "预算＄一千二百",
        "全角＄不是货币符号，保持原样"
    );
    assert_eq!(en("$2.5M"), "two point five million dollars");
    assert_eq!(en("¥100"), "one hundred yuan");
    assert_eq!(en("$1.5 billion"), "one point five billion dollars");
    assert_eq!(en("$0.99"), "zero dollars ninety-nine cents");
    assert_eq!(en("$50"), "fifty dollars");
}

// ───────────── 票 43：单位读音（不换算） ─────────────

#[test]
fn numeric_norm_unit_symbols_cjk() {
    assert_eq!(zh("5kg"), "五千克");
    assert_eq!(zh("10 km"), "十公里");
    assert_eq!(zh("3.5cm"), "三点五厘米");
    assert_eq!(zh("200mg"), "二百毫克");
    assert_eq!(zh("250ml"), "二百五十毫升");
    assert_eq!(zh("25℃"), "二十五摄氏度");
    assert_eq!(zh("25°C"), "二十五摄氏度");
    assert_eq!(zh("100km/h"), "一百公里每小时");
    assert_eq!(zh("５kg"), "五千克");
    assert_eq!(zh("5-10kg"), "五到十千克");
}

#[test]
fn numeric_norm_unit_symbols_western() {
    assert_eq!(en("5kg"), "five kilograms");
    assert_eq!(en("1kg"), "one kilogram");
    assert_eq!(en("10 km"), "ten kilometers");
    assert_eq!(en("200mg"), "two hundred milligrams");
    assert_eq!(en("250ml"), "two hundred fifty milliliters");
    assert_eq!(en("25°C"), "twenty-five degrees Celsius");
    assert_eq!(en("72°F"), "seventy-two degrees Fahrenheit");
    assert_eq!(en("100km/h"), "one hundred kilometers per hour");
    assert_eq!(en("5-10kg"), "five to ten kilograms");
    // 单位只读符号、不做换算：朗读文本里不能出现换算值。
    assert!(!en("5 miles").contains("kilometer"));
}

// ───────────── 票 43：常见缩写 ─────────────

#[test]
fn numeric_norm_abbreviations_expand_in_cjk() {
    assert_eq!(zh("AI 和 GDP"), "人工智能 和 国内生产总值");
    assert_eq!(zh("API 文档"), "接口 文档");
    assert_eq!(zh("CEO 发言"), "首席执行官 发言");
    assert_eq!(zh("CPU 和 GPU"), "中央处理器 和 图形处理器");
    assert_eq!(zh("VIP 客户"), "贵宾 客户");
    assert_eq!(zh("FAQ 页面"), "常见问题 页面");
    assert_eq!(zh("KPI 指标"), "关键指标 指标");
    assert_eq!(zh("IT 部门"), "信息技术 部门");
    assert_eq!(zh("APP 更新"), "应用 更新");
    // 小写普通词不走缩写展开（it 不是 IT）。
    assert_eq!(zh("it"), "I T", "词表外小写英文逐字母拼读，不误展开缩写");
    // 西文读法保留缩写原样，交给 G2P。
    assert_eq!(en("AI and GDP"), "AI and GDP");
}

// ───────────── 票 43：URL / 邮箱 ─────────────

#[test]
fn numeric_norm_url_and_email_read_as_neutral_words() {
    assert_eq!(zh("访问 https://example.com/path 获取"), "访问 链接 获取");
    assert_eq!(zh("见 www.example.com。"), "见 链接。");
    assert_eq!(zh("（https://example.com）"), "（链接）");
    assert_eq!(zh("https://x.io/a?b=1"), "链接");
    assert_eq!(zh("example.com"), "链接");
    assert_eq!(zh("联系 alice@example.com 获取"), "联系 邮箱 获取");
    assert_eq!(zh("bob.smith+tag@mail.example.org"), "邮箱");
    assert_eq!(en("visit https://example.com now"), "visit link now");
    assert_eq!(en("mail bob@example.com"), "mail email");
    assert_eq!(en("www.example.org"), "link");
    // 非网址（无白名单 TLD / 无点）保持原样，不误判。
    assert_eq!(zh("e.g."), "e.g.");
    assert_eq!(en("e.g. this"), "e.g. this");
}

// ───────────── 票 43：词表外英文逐字母拼读 ─────────────

#[test]
fn numeric_norm_oov_english_spelled_in_cjk() {
    assert_eq!(zh("Kubernetes"), "K U B E R N E T E S");
    assert_eq!(zh("Docker"), "D O C K E R");
    assert_eq!(zh("Alice"), "A L I C E");
    assert_eq!(zh("NASA"), "N A S A");
    assert_eq!(zh("用 TensorFlow 训练"), "用 T E N S O R F L O W 训练");
    assert_eq!(zh("hello world"), "hello world", "词表内常用词保留");
    assert_eq!(zh("Zoom 和 GitHub"), "Zoom 和 GitHub");
    // 型号/代码不拆。
    assert_eq!(zh("Q3"), "Q3");
    assert_eq!(zh("GPT-4"), "GPT-4");
    assert_eq!(zh("H264"), "H264");
    assert_eq!(zh("v1.2.3"), "v1.2.3");
    // 西文读法不逐字母拼读。
    assert_eq!(en("Kubernetes"), "Kubernetes");
}

// ───────────── 票 43：幂等与语义 ─────────────

#[test]
fn numeric_norm_is_idempotent() {
    let samples = [
        "２０２４年３月５日 增长3.5% 预算$1,200 5kg 25℃",
        "Kubernetes 5kg https://example.com $3.50 50% AI API",
        "联系 alice@example.com，10:05 开会，2020-2024年，-5°C",
        "hello world and GPT-4 and 100km/h",
    ];
    for s in samples {
        let once = zh(s);
        assert_eq!(zh(&once), once, "Cjk 幂等失败：{s} → {once}");
        let once = en(s);
        assert_eq!(en(&once), once, "Western 幂等失败：{s} → {once}");
    }
}

#[test]
fn numeric_norm_keeps_number_and_date_content() {
    // 规范化只换读法，不改变数值/日期内容：逐位读出的数字序列必须与原文一致。
    assert_eq!(zh("2024年3月5日"), "二零二四年三月五日");
    assert!(zh("2024年3月5日").starts_with("二零二四"));
    assert_eq!(
        en("$1,234.56"),
        "one thousand two hundred thirty-four dollars fifty-six cents"
    );
    assert!(en("in 2025").contains("twenty twenty-five"));
    // 不在词表里的英文词即使被拼读，字母序列也不变。
    let spelled: String = zh("Kubernetes")
        .chars()
        .filter(|c| c.is_ascii_alphabetic())
        .collect();
    assert_eq!(spelled, "KUBERNETES");
}
