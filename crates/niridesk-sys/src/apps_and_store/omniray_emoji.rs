//! Compact static bilingual (`zh_CN` + `en_US`) emoji, symbol, arrow, math/UI glyph, and
//! kaomoji catalog for Omni-Ray's `:` power mode.
//!
//! - **What this file owns**: [`EmojiCategory`], [`EmojiEntry`], [`EMOJI_TABLE`] (`&'static`
//!   table living strictly in `.rodata` shared pages with ~0 MiB heap overhead), and
//!   [`search_emojis`].
//! - **Explicitly does NOT own**: Clipboard publishing, snippet templates (`omniray_snippets.rs`),
//!   or GTK4 rendering (`niridesk-shell`).
//! - **Memory & safety invariants**: Zero heap allocation for the catalog itself, zero I/O,
//!   zero external crates, and deterministic scoring with bounded result count (`limit`).

/// Logical category grouping for Omni-Ray's `:` picker badges and keyword matching.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmojiCategory {
    Smileys,
    Hands,
    Hearts,
    Nature,
    Objects,
    Arrows,
    Symbols,
    MathUi,
    Kaomoji,
}

impl EmojiCategory {
    /// Pure Simplified Chinese category label.
    pub const fn label_zh(self) -> &'static str {
        match self {
            Self::Smileys => "表情",
            Self::Hands => "手势",
            Self::Hearts => "爱心",
            Self::Nature => "自然",
            Self::Objects => "物品",
            Self::Arrows => "箭头",
            Self::Symbols => "符号",
            Self::MathUi => "数学与界面",
            Self::Kaomoji => "颜文字",
        }
    }

    /// Pure English category label.
    pub const fn label_en(self) -> &'static str {
        match self {
            Self::Smileys => "Smileys",
            Self::Hands => "Gestures",
            Self::Hearts => "Hearts",
            Self::Nature => "Nature",
            Self::Objects => "Objects",
            Self::Arrows => "Arrows",
            Self::Symbols => "Symbols",
            Self::MathUi => "Math & UI",
            Self::Kaomoji => "Kaomoji",
        }
    }

    /// Bilingual search keyword token for this category.
    const fn search_hint(self) -> &'static str {
        match self {
            Self::Smileys => "emoji face smile 表情 笑脸",
            Self::Hands => "hand gesture people 手势 人物",
            Self::Hearts => "heart love emotion 爱心 喜欢",
            Self::Nature => "nature animal weather food 自然 动物 天气 食物",
            Self::Objects => "object tech dev work 物品 科技 开发",
            Self::Arrows => "arrow direction 箭头 方向",
            Self::Symbols => "symbol status mark 符号 状态 标记",
            Self::MathUi => "math box ui glyph 数学 界面 框线",
            Self::Kaomoji => "kaomoji emoticon 颜文字 卖萌",
        }
    }
}

/// Static `.rodata` descriptor for one copyable emoji, glyph, or kaomoji entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EmojiEntry {
    pub glyph: &'static str,
    pub name_zh: &'static str,
    pub name_en: &'static str,
    pub category: EmojiCategory,
    pub keywords: &'static str,
}

const fn e(
    glyph: &'static str,
    name_zh: &'static str,
    name_en: &'static str,
    category: EmojiCategory,
    keywords: &'static str,
) -> EmojiEntry {
    EmojiEntry {
        glyph,
        name_zh,
        name_en,
        category,
        keywords,
    }
}

/// Curated static table (370+ high-frequency emojis, arrows, math/UI glyphs, and kaomoji).
pub static EMOJI_TABLE: &[EmojiEntry] = &[
    // --- Smileys & Expressions (84) ---
    e("😀", "笑脸", "Grinning Face", EmojiCategory::Smileys, "smile happy grin 开心 微笑"),
    e("😃", "大笑", "Grinning Big Eyes", EmojiCategory::Smileys, "happy smile joy 高兴 大笑"),
    e("😄", "眯眼笑", "Grinning Smiling Eyes", EmojiCategory::Smileys, "happy glad laugh 开心 嘻嘻"),
    e("😁", "露齿笑", "Beaming Face", EmojiCategory::Smileys, "grin happy teeth 咧嘴"),
    e("😆", "狂笑", "Squinting Laugh", EmojiCategory::Smileys, "xd haha lol 哈哈 爆笑"),
    e("😅", "汗笑", "Grinning Sweat", EmojiCategory::Smileys, "awkward relief nervous 尴尬 擦汗"),
    e("🤣", "笑哭打滚", "ROFL", EmojiCategory::Smileys, "lol funny laugh 笑喷 哈哈"),
    e("😂", "笑哭", "Joy Tears", EmojiCategory::Smileys, "lol cry laugh 喜极而泣"),
    e("🙂", "浅笑", "Slightly Smiling", EmojiCategory::Smileys, "smile polite ok 礼貌 微笑"),
    e("🙃", "倒脸", "Upside Down", EmojiCategory::Smileys, "sarcasm silly 倒立 呵呵"),
    e("😉", "眨眼", "Winking Face", EmojiCategory::Smileys, "wink flirt playful 调皮"),
    e("😊", "害羞微笑", "Smiling Blushing", EmojiCategory::Smileys, "warm cute blush 温暖 可爱"),
    e("😇", "天使笑", "Halo Smile", EmojiCategory::Smileys, "angel innocent good 天使 乖巧"),
    e("🥰", "花痴爱心", "Smiling Hearts", EmojiCategory::Smileys, "love adore cute 喜欢 贴贴"),
    e("😍", "爱心眼", "Heart Eyes", EmojiCategory::Smileys, "love crush wow 迷恋"),
    e("🤩", "星星眼", "Star Struck", EmojiCategory::Smileys, "wow excited amazed 崇拜 惊喜"),
    e("😘", "飞吻", "Blowing Kiss", EmojiCategory::Smileys, "kiss love muah 亲亲"),
    e("😗", "亲吻", "Kissing Face", EmojiCategory::Smileys, "kiss 亲"),
    e("😚", "害羞亲吻", "Kissing Closed Eyes", EmojiCategory::Smileys, "kiss shy 羞涩亲"),
    e("😙", "微笑亲吻", "Kissing Smiling Eyes", EmojiCategory::Smileys, "kiss whistle"),
    e("🥲", "含泪微笑", "Smiling Tear", EmojiCategory::Smileys, "touched bittersweet 感动 强颜欢笑"),
    e("😋", "好吃舔嘴", "Yummy Face", EmojiCategory::Smileys, "delicious food tasty 美味"),
    e("😛", "吐舌", "Tongue Out", EmojiCategory::Smileys, "playful blep 调皮"),
    e("😜", "眨眼吐舌", "Winking Tongue", EmojiCategory::Smileys, "silly playful joke 恶作剧"),
    e("🤪", "疯狂鬼脸", "Zany Face", EmojiCategory::Smileys, "crazy wild goofy 搞怪"),
    e("😝", "眯眼吐舌", "Squinting Tongue", EmojiCategory::Smileys, "silly playful 吐舌"),
    e("🤑", "发财眼", "Money Mouth", EmojiCategory::Smileys, "rich cash dollar 赚钱 发财"),
    e("🤗", "抱抱", "Hugging Face", EmojiCategory::Smileys, "hug warm comfort 拥抱 安慰"),
    e("🤭", "捂嘴偷笑", "Hand Over Mouth", EmojiCategory::Smileys, "oops giggle shy 偷笑 哎呀"),
    e("🤫", "嘘声", "Shushing Face", EmojiCategory::Smileys, "quiet secret shh 保密 安静"),
    e("🤔", "思考", "Thinking Face", EmojiCategory::Smileys, "think hmm wonder 琢磨 疑问"),
    e("🫡", "敬礼", "Saluting Face", EmojiCategory::Smileys, "salute respect yesir 收到 明白"),
    e("🤐", "闭嘴", "Zipper Mouth", EmojiCategory::Smileys, "secret mute silent 沉默 闭嘴"),
    e("🤨", "挑眉", "Raised Eyebrow", EmojiCategory::Smileys, "skeptical sus doubt 怀疑"),
    e("😐", "面无表情", "Neutral Face", EmojiCategory::Smileys, "meh blank flat 无语"),
    e("😑", "无语", "Expressionless", EmojiCategory::Smileys, "meh blank deadpan 麻了"),
    e("😶", "无口", "No Mouth", EmojiCategory::Smileys, "speechless silent 沉默"),
    e("🫠", "融化", "Melting Face", EmojiCategory::Smileys, "melt embarrassed hot 社死 化了"),
    e("😏", "得意笑", "Smirking Face", EmojiCategory::Smileys, "smirk sly cool 坏笑"),
    e("😒", "斜眼嫌弃", "Unamused Face", EmojiCategory::Smileys, "bored sideeye 嫌弃"),
    e("🙄", "翻白眼", "Rolling Eyes", EmojiCategory::Smileys, "annoyed eye roll 无语 白眼"),
    e("😬", "尴尬咬牙", "Grimacing Face", EmojiCategory::Smileys, "awkward cringe yikes 牙疼"),
    e("😌", "安心舒缓", "Relieved Face", EmojiCategory::Smileys, "calm peace zen 放松"),
    e("😔", "失落低头", "Pensive Face", EmojiCategory::Smileys, "sad down sorry 难过 沮丧"),
    e("😪", "犯困", "Sleepy Face", EmojiCategory::Smileys, "tired sleep 困了"),
    e("🤤", "流口水", "Drooling Face", EmojiCategory::Smileys, "hungry want 馋了"),
    e("😴", "睡觉", "Sleeping Face", EmojiCategory::Smileys, "zzz sleep night 晚安 睡着"),
    e("😷", "戴口罩", "Medical Mask", EmojiCategory::Smileys, "sick mask health 生病"),
    e("🤒", "发烧", "Thermometer Face", EmojiCategory::Smileys, "sick fever 感冒"),
    e("🤕", "头缠绷带", "Head Bandage", EmojiCategory::Smileys, "hurt injury 受伤"),
    e("🤢", "恶心", "Nauseated Face", EmojiCategory::Smileys, "sick gross 难受"),
    e("🤧", "打喷嚏", "Sneezing Face", EmojiCategory::Smileys, "cold tissue 阿嚏"),
    e("🥵", "热晕", "Hot Face", EmojiCategory::Smileys, "heat sweat summer 好热"),
    e("🥶", "冻僵", "Cold Face", EmojiCategory::Smileys, "freeze winter ice 好冷"),
    e("🥴", "晕乎乎", "Woozy Face", EmojiCategory::Smileys, "dizzy drunk 眩晕"),
    e("😵", "晕倒", "Dizzy Face", EmojiCategory::Smileys, "knocked out 宕机"),
    e("🤯", "脑洞炸裂", "Exploding Head", EmojiCategory::Smileys, "mindblown shock 震撼 破防"),
    e("🤠", "牛仔笑", "Cowboy Hat", EmojiCategory::Smileys, "yeehaw western 牛仔"),
    e("🥳", "派对庆祝", "Partying Face", EmojiCategory::Smileys, "party celebrate yay 庆祝 生日"),
    e("🥸", "伪装眼镜", "Disguised Face", EmojiCategory::Smileys, "incognito spy 伪装"),
    e("😎", "墨镜酷", "Sunglasses Cool", EmojiCategory::Smileys, "cool awesome shades 帅气 酷"),
    e("🤓", "书呆子", "Nerd Face", EmojiCategory::Smileys, "geek code smart 学霸 极客"),
    e("🧐", "单片眼镜", "Monocle Face", EmojiCategory::Smileys, "inspect examine 审视 调查"),
    e("😕", "困惑", "Confused Face", EmojiCategory::Smileys, "huh unsure 疑惑"),
    e("🫤", "撇嘴犹豫", "Diagonal Mouth", EmojiCategory::Smileys, "unsure meh 纠结"),
    e("😟", "担心", "Worried Face", EmojiCategory::Smileys, "anxious worry 焦虑"),
    e("🙁", "微皱眉", "Slightly Frowning", EmojiCategory::Smileys, "sad frown 不开心"),
    e("😮", "惊讶张嘴", "Open Mouth", EmojiCategory::Smileys, "wow omg surprised 哇塞"),
    e("😲", "震惊", "Astonished Face", EmojiCategory::Smileys, "shock wow 惊呆"),
    e("😳", "脸红发懵", "Flushed Face", EmojiCategory::Smileys, "embarrassed shy 脸红 懵"),
    e("🥺", "委屈巴巴", "Pleading Face", EmojiCategory::Smileys, "puppy eyes pls 求求 眼眶湿"),
    e("🥹", "泪目感动", "Holding Back Tears", EmojiCategory::Smileys, "touched proud 感动"),
    e("😨", "害怕", "Fearful Face", EmojiCategory::Smileys, "scared panic 惊恐"),
    e("😰", "冷汗焦虑", "Anxious Sweat", EmojiCategory::Smileys, "nervous stress 慌张"),
    e("😭", "大哭", "Loudly Crying", EmojiCategory::Smileys, "cry sob sad 哭泣 呜呜"),
    e("😱", "尖叫", "Screaming Fear", EmojiCategory::Smileys, "omg scream horror 吓死"),
    e("😖", "苦闷", "Confounded Face", EmojiCategory::Smileys, "frustrated 崩溃"),
    e("😞", "失望", "Disappointed Face", EmojiCategory::Smileys, "sad letdown 遗憾"),
    e("😤", "气呼呼", "Steam From Nose", EmojiCategory::Smileys, "proud hmph mad 傲娇 生气"),
    e("😡", "怒火中烧", "Enraged Face", EmojiCategory::Smileys, "angry rage mad 愤怒"),
    e("😠", "生气", "Angry Face", EmojiCategory::Smileys, "mad grumpy 生气"),
    e("💀", "骷髅", "Skull", EmojiCategory::Smileys, "dead lol rip 笑死 凉了"),
    e("👻", "小幽灵", "Ghost", EmojiCategory::Smileys, "boo spooky cute 幽灵 万圣节"),
    e("🤖", "机器人", "Robot", EmojiCategory::Smileys, "ai bot automation 人工智能 自动"),

    // --- Hands & Gestures (44) ---
    e("👋", "挥手", "Waving Hand", EmojiCategory::Hands, "hello hi bye 你好 再见"),
    e("🤚", "抬手掌", "Raised Back Hand", EmojiCategory::Hands, "stop hand 停"),
    e("✋", "举手", "Raised Hand", EmojiCategory::Hands, "stop highfive 击掌"),
    e("🖖", "瓦肯礼", "Vulcan Salute", EmojiCategory::Hands, "spock peace 致敬"),
    e("👌", "没问题", "OK Hand", EmojiCategory::Hands, "ok good perfect 好的 完美"),
    e("🤌", "捏手指", "Pinched Fingers", EmojiCategory::Hands, "chef kiss italian 细节"),
    e("✌️", "比耶", "Victory Hand", EmojiCategory::Hands, "peace win two 胜利"),
    e("🤞", "祈祷好运", "Crossed Fingers", EmojiCategory::Hands, "luck hope 好运"),
    e("🫰", "比心手", "Finger Heart", EmojiCategory::Hands, "love cute korean 比心"),
    e("🤟", "爱你手势", "Love You Gesture", EmojiCategory::Hands, "ily rock 爱你"),
    e("🤘", "摇滚", "Sign of Horns", EmojiCategory::Hands, "rock metal 摇滚"),
    e("👈", "向左指", "Point Left", EmojiCategory::Hands, "left here 左边"),
    e("👉", "向右指", "Point Right", EmojiCategory::Hands, "right next 右边"),
    e("👆", "向上指", "Point Up", EmojiCategory::Hands, "up above 上面"),
    e("👇", "向下指", "Point Down", EmojiCategory::Hands, "down below 下面"),
    e("☝️", "食指朝上", "Index Pointing Up", EmojiCategory::Hands, "note one first 注意"),
    e("👍", "点赞", "Thumbs Up", EmojiCategory::Hands, "like approve yes lgtm 赞 好"),
    e("👎", "踩", "Thumbs Down", EmojiCategory::Hands, "dislike no bad 差评 不行"),
    e("✊", "握拳", "Raised Fist", EmojiCategory::Hands, "fight power 加油"),
    e("👊", "碰拳", "Oncoming Fist", EmojiCategory::Hands, "bro bump 击拳"),
    e("👏", "鼓掌", "Clapping Hands", EmojiCategory::Hands, "applause bravo congrats 掌声"),
    e("🙌", "欢呼举手", "Raising Hands", EmojiCategory::Hands, "yay hooray praise 太棒"),
    e("🫶", "双手比心", "Heart Hands", EmojiCategory::Hands, "love thanks 感恩 比心"),
    e("👐", "张开双手", "Open Hands", EmojiCategory::Hands, "hug jazz 拥抱"),
    e("🤝", "握手", "Handshake", EmojiCategory::Hands, "deal agree partner 合作 成交"),
    e("🙏", "合十拜托", "Folded Hands", EmojiCategory::Hands, "please thanks pray 感谢 拜托"),
    e("✍️", "书写", "Writing Hand", EmojiCategory::Hands, "write note edit 记录 写作"),
    e("💪", "强壮肌肉", "Flexed Biceps", EmojiCategory::Hands, "strong gym power 力量 加油"),
    e("👀", "双眼注视", "Eyes", EmojiCategory::Hands, "look watch review 围观 关注"),
    e("👁️", "眼睛", "Eye", EmojiCategory::Hands, "see view 视觉"),
    e("🧠", "大脑", "Brain", EmojiCategory::Hands, "smart idea think 智慧 灵感"),
    e("🫂", "相拥", "People Hugging", EmojiCategory::Hands, "comfort hug 抱抱"),
    e("🧑‍💻", "程序员", "Technologist", EmojiCategory::Hands, "dev coder engineer 开发 写代码"),
    e("🐱", "猫猫", "Cat Face", EmojiCategory::Hands, "cat kitty niridesk meow 猫咪 可爱"),
    e("😺", "微笑猫", "Grinning Cat", EmojiCategory::Hands, "cat happy meow 开心猫"),
    e("😸", "眯眼笑猫", "Smiling Cat", EmojiCategory::Hands, "cat joy 笑猫"),
    e("😹", "笑哭猫", "Joy Cat", EmojiCategory::Hands, "cat lol 笑哭"),
    e("😻", "爱心眼猫", "Heart Eyes Cat", EmojiCategory::Hands, "cat love 喜欢猫"),
    e("😼", "得意猫", "Smirking Cat", EmojiCategory::Hands, "cat smug 得意"),
    e("😽", "亲亲猫", "Kissing Cat", EmojiCategory::Hands, "cat kiss 亲亲"),
    e("🙀", "惊讶猫", "Weary Cat", EmojiCategory::Hands, "cat shock 吓到"),
    e("😿", "哭泣猫", "Crying Cat", EmojiCategory::Hands, "cat sad 委屈"),
    e("🐾", "猫爪印", "Paw Prints", EmojiCategory::Hands, "cat paw niridesk 爪爪"),
    e("🦊", "小狐狸", "Fox", EmojiCategory::Hands, "fox cute firefox 狐狸"),

    // --- Hearts & Reactions (26) ---
    e("❤️", "红心", "Red Heart", EmojiCategory::Hearts, "love heart like 喜欢 爱"),
    e("🩷", "粉心", "Pink Heart", EmojiCategory::Hearts, "pink love cute 粉色 甜"),
    e("🧡", "橙心", "Orange Heart", EmojiCategory::Hearts, "warm orange 橙色"),
    e("💛", "黄心", "Yellow Heart", EmojiCategory::Hearts, "bright gold 黄色"),
    e("💚", "绿心", "Green Heart", EmojiCategory::Hearts, "green nature 绿色"),
    e("🩵", "浅蓝心", "Light Blue Heart", EmojiCategory::Hearts, "cyan sky blue 青色 蓝"),
    e("💙", "蓝心", "Blue Heart", EmojiCategory::Hearts, "blue arch linux 蓝色"),
    e("💜", "紫心", "Purple Heart", EmojiCategory::Hearts, "purple violet 紫色"),
    e("🖤", "黑心", "Black Heart", EmojiCategory::Hearts, "dark gothic 黑色"),
    e("🤍", "白心", "White Heart", EmojiCategory::Hearts, "pure white 白色"),
    e("💔", "心碎", "Broken Heart", EmojiCategory::Hearts, "sad breakup 伤心"),
    e("❤️‍🔥", "炽热红心", "Heart On Fire", EmojiCategory::Hearts, "passion love 热情"),
    e("💕", "双爱心", "Two Hearts", EmojiCategory::Hearts, "love cute 贴贴"),
    e("💞", "旋转爱心", "Revolving Hearts", EmojiCategory::Hearts, "love romance"),
    e("💓", "心跳", "Beating Heart", EmojiCategory::Hearts, "pulse love 心动"),
    e("💗", "渐变爱心", "Growing Heart", EmojiCategory::Hearts, "love sweet"),
    e("💖", "闪耀爱心", "Sparkling Heart", EmojiCategory::Hearts, "sparkle love 闪亮"),
    e("💘", "丘比特之心", "Heart Arrow", EmojiCategory::Hearts, "cupid love 一见钟情"),
    e("💝", "礼盒爱心", "Heart Ribbon", EmojiCategory::Hearts, "gift love 礼物"),
    e("💯", "满分一百", "Hundred Points", EmojiCategory::Hearts, "perfect 100 满分"),
    e("💢", "怒气符号", "Anger Symbol", EmojiCategory::Hearts, "anime mad 生气"),
    e("💥", "爆炸", "Collision", EmojiCategory::Hearts, "boom crash bang 炸裂"),
    e("💫", "头晕星光", "Dizzy Star", EmojiCategory::Hearts, "star magic 闪耀"),
    e("💦", "汗滴", "Sweat Droplets", EmojiCategory::Hearts, "water sweat 急了"),
    e("💨", "冲刺风", "Dashing Away", EmojiCategory::Hearts, "fast wind run 飞快"),
    e("💤", "睡眠符号", "ZZZ", EmojiCategory::Hearts, "sleep rest 睡觉"),

    // --- Nature, Weather, Animals & Food (48) ---
    e("🔥", "火焰", "Fire", EmojiCategory::Nature, "hot lit streak 热门 燃"),
    e("✨", "闪光", "Sparkles", EmojiCategory::Nature, "magic new clean polish 闪亮 优化"),
    e("⭐", "星星", "Star", EmojiCategory::Nature, "favorite star 收藏 星标"),
    e("🌟", "闪亮星", "Glowing Star", EmojiCategory::Nature, "bright best 闪耀"),
    e("⚡", "闪电", "High Voltage", EmojiCategory::Nature, "fast zap power perf 性能 极速"),
    e("🌈", "彩虹", "Rainbow", EmojiCategory::Nature, "color pride 彩虹"),
    e("☀️", "太阳", "Sun", EmojiCategory::Nature, "day light bright 白天 晴天"),
    e("🌙", "弯月", "Crescent Moon", EmojiCategory::Nature, "night dark sleep 夜间 深色"),
    e("☁️", "云朵", "Cloud", EmojiCategory::Nature, "weather cloud sync 云端"),
    e("🌧️", "下雨", "Rain Cloud", EmojiCategory::Nature, "weather rain 雨天"),
    e("❄️", "雪花", "Snowflake", EmojiCategory::Nature, "cold winter freeze 冻结"),
    e("🌊", "海浪", "Water Wave", EmojiCategory::Nature, "sea ocean flow 流动"),
    e("🌸", "樱花", "Cherry Blossom", EmojiCategory::Nature, "pink spring flower 春天"),
    e("🌹", "玫瑰", "Rose", EmojiCategory::Nature, "flower love 浪漫"),
    e("🌻", "向日葵", "Sunflower", EmojiCategory::Nature, "happy sun flower 阳光"),
    e("🍀", "四叶草", "Four Leaf Clover", EmojiCategory::Nature, "luck lucky 幸运"),
    e("🌿", "绿植", "Herb", EmojiCategory::Nature, "eco green nature 节能"),
    e("🍃", "落叶", "Leaf Fluttering", EmojiCategory::Nature, "wind eco 清新"),
    e("🌲", "常青树", "Evergreen Tree", EmojiCategory::Nature, "forest tree 森林"),
    e("🍁", "枫叶", "Maple Leaf", EmojiCategory::Nature, "autumn fall 秋天"),
    e("🐶", "小狗", "Dog Face", EmojiCategory::Nature, "dog puppy 狗狗"),
    e("🐰", "小兔子", "Rabbit Face", EmojiCategory::Nature, "bunny cute 兔兔"),
    e("🐼", "熊猫", "Panda", EmojiCategory::Nature, "cute bear 国宝"),
    e("🐧", "企鹅", "Penguin", EmojiCategory::Nature, "linux tux arch 企鹅"),
    e("🦋", "蝴蝶", "Butterfly", EmojiCategory::Nature, "pretty transform 蝴蝶"),
    e("🐝", "小蜜蜂", "Honeybee", EmojiCategory::Nature, "busy bug 蜜蜂"),
    e("🐞", "瓢虫", "Lady Beetle", EmojiCategory::Nature, "bug debug 缺陷"),
    e("🐛", "小虫子", "Bug", EmojiCategory::Nature, "bug issue error 报错"),
    e("🦈", "鲨鱼", "Shark", EmojiCategory::Nature, "fast ocean 鲨鱼"),
    e("🐳", "喷水鲸鱼", "Spouting Whale", EmojiCategory::Nature, "docker whale 容器"),
    e("🦀", "螃蟹", "Crab", EmojiCategory::Nature, "rust ferris lang 锈语言"),
    e("☕", "热咖啡", "Hot Beverage", EmojiCategory::Nature, "coffee cafe break 咖啡 提神"),
    e("🍵", "热茶", "Teacup", EmojiCategory::Nature, "tea matcha 抹茶 喝茶"),
    e("🧋", "珍珠奶茶", "Bubble Tea", EmojiCategory::Nature, "boba drink 奶茶"),
    e("🍺", "啤酒", "Beer Mug", EmojiCategory::Nature, "cheers drink 干杯"),
    e("🍰", "草莓蛋糕", "Shortcake", EmojiCategory::Nature, "cake sweet birthday 甜点"),
    e("🎂", "生日蛋糕", "Birthday Cake", EmojiCategory::Nature, "birthday party 生日"),
    e("🍕", "披萨", "Pizza", EmojiCategory::Nature, "food dinner 夜宵"),
    e("🍜", "拉面", "Steaming Bowl", EmojiCategory::Nature, "ramen noodle 面条"),
    e("🍣", "寿司", "Sushi", EmojiCategory::Nature, "food japanese 寿司"),
    e("🍙", "饭团", "Rice Ball", EmojiCategory::Nature, "onigiri food 饭团"),
    e("🍓", "草莓", "Strawberry", EmojiCategory::Nature, "berry sweet fruit 草莓"),
    e("🍑", "桃子", "Peach", EmojiCategory::Nature, "fruit pink 桃子"),
    e("🍎", "红苹果", "Red Apple", EmojiCategory::Nature, "fruit apple 苹果"),
    e("🍉", "西瓜", "Watermelon", EmojiCategory::Nature, "summer fruit 西瓜"),
    e("🍋", "柠檬", "Lemon", EmojiCategory::Nature, "sour yellow 柠檬"),
    e("🥑", "牛油果", "Avocado", EmojiCategory::Nature, "healthy green"),
    e("🍪", "曲奇饼干", "Cookie", EmojiCategory::Nature, "snack sweet 饼干"),

    // --- Objects, Tech, Dev & Media (52) ---
    e("🚀", "火箭", "Rocket", EmojiCategory::Objects, "launch deploy ship 发布 上线"),
    e("🎉", "拉花庆祝", "Party Popper", EmojiCategory::Objects, "tada celebrate release 庆祝"),
    e("🎊", "彩带球", "Confetti Ball", EmojiCategory::Objects, "party celebrate 欢庆"),
    e("🎁", "礼物", "Wrapped Gift", EmojiCategory::Objects, "present reward 礼盒"),
    e("🏆", "奖杯", "Trophy", EmojiCategory::Objects, "win award best 冠军 成就"),
    e("🎯", "靶心", "Bullseye", EmojiCategory::Objects, "target goal focus 目标 精准"),
    e("💡", "灯泡灵感", "Light Bulb", EmojiCategory::Objects, "idea tip hint 想法 提示"),
    e("📌", "图钉", "Pushpin", EmojiCategory::Objects, "pin important 置顶"),
    e("📍", "定位钉", "Round Pushpin", EmojiCategory::Objects, "location pin 位置"),
    e("📎", "回形针", "Paperclip", EmojiCategory::Objects, "attach file 附件"),
    e("📝", "备忘录", "Memo", EmojiCategory::Objects, "note doc todo 记录 文档"),
    e("📋", "剪贴板", "Clipboard", EmojiCategory::Objects, "copy paste 剪贴板"),
    e("📁", "文件夹", "File Folder", EmojiCategory::Objects, "dir directory 目录"),
    e("📂", "打开文件夹", "Open Folder", EmojiCategory::Objects, "dir open 打开"),
    e("📄", "文件", "Page Facing Up", EmojiCategory::Objects, "file doc 文本"),
    e("🔍", "放大镜", "Magnifying Glass", EmojiCategory::Objects, "search find lookup 搜索"),
    e("🔑", "钥匙", "Key", EmojiCategory::Objects, "auth token password 密钥"),
    e("🔒", "上锁", "Locked", EmojiCategory::Objects, "secure private lock 安全 锁定"),
    e("🔓", "解锁", "Unlocked", EmojiCategory::Objects, "open unlock 解锁"),
    e("🛡️", "护盾", "Shield", EmojiCategory::Objects, "security protect 防护 安全"),
    e("⚙️", "齿轮设置", "Gear", EmojiCategory::Objects, "settings config opt 设置 配置"),
    e("🔧", "扳手", "Wrench", EmojiCategory::Objects, "fix tool patch 修复"),
    e("🛠️", "工具", "Hammer Wrench", EmojiCategory::Objects, "build devops 工具"),
    e("🔨", "锤子", "Hammer", EmojiCategory::Objects, "build make 构建"),
    e("🧪", "试管实验", "Test Tube", EmojiCategory::Objects, "test lab qa 测试 实验"),
    e("🧬", "基因", "DNA", EmojiCategory::Objects, "core architecture 架构"),
    e("📦", "包裹", "Package", EmojiCategory::Objects, "pkg cargo pacman 打包 安装包"),
    e("🧹", "扫把清理", "Broom", EmojiCategory::Objects, "clean refactor 清理 重构"),
    e("🗑️", "垃圾桶", "Wastebasket", EmojiCategory::Objects, "delete trash rm 删除"),
    e("💻", "笔记本电脑", "Laptop", EmojiCategory::Objects, "pc dev linux 电脑 终端"),
    e("🖥️", "显示器", "Desktop Computer", EmojiCategory::Objects, "monitor screen 屏幕"),
    e("⌨️", "键盘", "Keyboard", EmojiCategory::Objects, "type shortcut key 快捷键"),
    e("🖱️", "鼠标", "Computer Mouse", EmojiCategory::Objects, "click pointer 指针"),
    e("🎮", "游戏手柄", "Video Game", EmojiCategory::Objects, "game play steam 游戏"),
    e("🎧", "耳机", "Headphone", EmojiCategory::Objects, "audio music sound 音频 音乐"),
    e("🎵", "音符", "Musical Note", EmojiCategory::Objects, "music song 旋律"),
    e("🔊", "高音量", "Speaker High", EmojiCategory::Objects, "volume sound 声音"),
    e("🔇", "静音", "Muted Speaker", EmojiCategory::Objects, "mute silent 静音"),
    e("🔔", "通知铃铛", "Bell", EmojiCategory::Objects, "notify alert 提醒 通知"),
    e("🔕", "勿扰铃铛", "Bell Slash", EmojiCategory::Objects, "dnd mute silent 勿扰"),
    e("📷", "相机", "Camera", EmojiCategory::Objects, "photo screenshot 截图"),
    e("🎨", "调色板", "Artist Palette", EmojiCategory::Objects, "theme color design 主题 配色"),
    e("📐", "三角尺", "Triangular Ruler", EmojiCategory::Objects, "layout grid ui 排版"),
    e("📏", "直尺", "Straight Ruler", EmojiCategory::Objects, "measure px size 尺寸"),
    e("⏱️", "秒表", "Stopwatch", EmojiCategory::Objects, "time latency perf 耗时"),
    e("⏳", "沙漏", "Hourglass", EmojiCategory::Objects, "wait loading pending 等待"),
    e("📅", "日历", "Calendar", EmojiCategory::Objects, "date schedule 日期 日程"),
    e("🔗", "链接", "Link", EmojiCategory::Objects, "url href 网址"),
    e("🌐", "地球网络", "Globe", EmojiCategory::Objects, "web net i18n 网络 全球"),
    e("📡", "信号天线", "Satellite Antenna", EmojiCategory::Objects, "wifi ipc radio 信号"),
    e("🔋", "电池", "Battery", EmojiCategory::Objects, "power energy 电量"),
    e("🔌", "插头", "Electric Plug", EmojiCategory::Objects, "connect ac 电源"),

    // --- Arrows (30) ---
    e("←", "左箭头", "Left Arrow", EmojiCategory::Arrows, "left prev back 向左"),
    e("→", "右箭头", "Right Arrow", EmojiCategory::Arrows, "right next to 向右"),
    e("↑", "上箭头", "Up Arrow", EmojiCategory::Arrows, "up top inc 向上"),
    e("↓", "下箭头", "Down Arrow", EmojiCategory::Arrows, "down bottom dec 向下"),
    e("↔", "左右双向箭头", "Left Right Arrow", EmojiCategory::Arrows, "swap both 双向"),
    e("↕", "上下双向箭头", "Up Down Arrow", EmojiCategory::Arrows, "resize vertical 纵向"),
    e("↖", "左上箭头", "Up Left Arrow", EmojiCategory::Arrows, "nw diagonal 左上"),
    e("↗", "右上箭头", "Up Right Arrow", EmojiCategory::Arrows, "ne external link 外链"),
    e("↘", "右下箭头", "Down Right Arrow", EmojiCategory::Arrows, "se diagonal 右下"),
    e("↙", "左下箭头", "Down Left Arrow", EmojiCategory::Arrows, "sw diagonal 左下"),
    e("⇒", "右双线箭头", "Double Right Arrow", EmojiCategory::Arrows, "implies then 推出"),
    e("⇐", "左双线箭头", "Double Left Arrow", EmojiCategory::Arrows, "implied left 左推"),
    e("⇔", "双向双线箭头", "Double Both Arrow", EmojiCategory::Arrows, "iff equiv 等价"),
    e("⇑", "上双线箭头", "Double Up Arrow", EmojiCategory::Arrows, "double up"),
    e("⇓", "下双线箭头", "Double Down Arrow", EmojiCategory::Arrows, "double down"),
    e("↩", "回车弯箭头", "Return Arrow", EmojiCategory::Arrows, "enter reply undo 返回"),
    e("↪", "转发弯箭头", "Hook Right Arrow", EmojiCategory::Arrows, "forward indent 缩进"),
    e("↺", "逆时针刷新", "Counterclockwise", EmojiCategory::Arrows, "undo reset 撤销"),
    e("↻", "顺时针刷新", "Clockwise", EmojiCategory::Arrows, "reload refresh 刷新"),
    e("⇄", "交换双箭头", "Swap Arrows", EmojiCategory::Arrows, "exchange toggle 交换"),
    e("⇅", "上下交换箭头", "Vertical Swap", EmojiCategory::Arrows, "sort order 排序"),
    e("➜", "粗右箭头", "Heavy Right Arrow", EmojiCategory::Arrows, "go next 指向"),
    e("▸", "小右三角", "Small Right Triangle", EmojiCategory::Arrows, "expand bullet 展开"),
    e("▾", "小下三角", "Small Down Triangle", EmojiCategory::Arrows, "collapse dropdown 下拉"),
    e("▴", "小上三角", "Small Up Triangle", EmojiCategory::Arrows, "up sort 升序"),
    e("◂", "小左三角", "Small Left Triangle", EmojiCategory::Arrows, "left prev 收起"),
    e("⟨", "左尖括号", "Left Angle Bracket", EmojiCategory::Arrows, "math inner 左尖"),
    e("⟩", "右尖括号", "Right Angle Bracket", EmojiCategory::Arrows, "math inner 右尖"),
    e("»", "双右书名号", "Right Guillemet", EmojiCategory::Arrows, "more next 双右"),
    e("«", "双左书名号", "Left Guillemet", EmojiCategory::Arrows, "back prev 双左"),

    // --- Symbols & Status (34) ---
    e("✅", "绿色对勾", "Check Mark Button", EmojiCategory::Symbols, "green done pass ok yes 通过 完成"),
    e("✔️", "对勾", "Check Mark", EmojiCategory::Symbols, "ok yes tick 勾选"),
    e("❌", "红色叉号", "Cross Mark", EmojiCategory::Symbols, "red fail error no close 失败 错误"),
    e("✖️", "叉号", "Heavy Cross", EmojiCategory::Symbols, "close cancel 关闭"),
    e("⚠️", "警告三角", "Warning", EmojiCategory::Symbols, "warn alert caution 注意 警告"),
    e("🚨", "警灯", "Rotating Light", EmojiCategory::Symbols, "critical alert emergency 严重"),
    e("ℹ️", "信息图标", "Information", EmojiCategory::Symbols, "info help tip 详情"),
    e("❓", "红色问号", "Question Mark", EmojiCategory::Symbols, "help ask 疑问"),
    e("❗", "红色感叹号", "Exclamation Mark", EmojiCategory::Symbols, "important bang 重要"),
    e("🚫", "禁止符号", "Prohibited", EmojiCategory::Symbols, "ban block forbidden 禁用"),
    e("⭕", "空心红圈", "Hollow Circle", EmojiCategory::Symbols, "yes ring 圈"),
    e("🟢", "绿点", "Green Circle", EmojiCategory::Symbols, "online active ok 在线"),
    e("🟡", "黄点", "Yellow Circle", EmojiCategory::Symbols, "idle warn pending 待机"),
    e("🟠", "橙点", "Orange Circle", EmojiCategory::Symbols, "orange warn 注意"),
    e("🔴", "红点", "Red Circle", EmojiCategory::Symbols, "offline error rec 离线 录制"),
    e("🔵", "蓝点", "Blue Circle", EmojiCategory::Symbols, "info blue 蓝点"),
    e("🟣", "紫点", "Purple Circle", EmojiCategory::Symbols, "purple 紫点"),
    e("⚫", "黑点", "Black Circle", EmojiCategory::Symbols, "black dot 黑点"),
    e("⚪", "白点", "White Circle", EmojiCategory::Symbols, "white dot 白点"),
    e("✓", "细对勾", "Light Check", EmojiCategory::Symbols, "tick ok yes 对勾"),
    e("✗", "细叉号", "Ballot X", EmojiCategory::Symbols, "no fail cross 错号"),
    e("★", "实心五角星", "Black Star", EmojiCategory::Symbols, "star fav 实星"),
    e("☆", "空心五角星", "White Star", EmojiCategory::Symbols, "star outline 空星"),
    e("◆", "实心菱形", "Black Diamond", EmojiCategory::Symbols, "diamond bullet 菱形"),
    e("◇", "空心菱形", "White Diamond", EmojiCategory::Symbols, "diamond outline 空菱形"),
    e("●", "实心圆点", "Bullet Dot", EmojiCategory::Symbols, "dot circle bullet 圆点"),
    e("○", "空心圆点", "Open Circle", EmojiCategory::Symbols, "ring circle 空圆"),
    e("·", "间隔号", "Middle Dot", EmojiCategory::Symbols, "sep interpunct 中点"),
    e("•", "项目符号点", "Bullet", EmojiCategory::Symbols, "list dot 列表点"),
    e("…", "省略号", "Ellipsis", EmojiCategory::Symbols, "dots more 省略"),
    e("—", "破折号", "Em Dash", EmojiCategory::Symbols, "dash long 破折"),
    e("–", "短破折号", "En Dash", EmojiCategory::Symbols, "range dash 连接"),
    e("§", "章节号", "Section Sign", EmojiCategory::Symbols, "sec doc 章节"),
    e("¶", "段落号", "Pilcrow", EmojiCategory::Symbols, "paragraph 段落"),

    // --- Math & UI Glyphs (36) ---
    e("±", "正负号", "Plus Minus", EmojiCategory::MathUi, "tol range 正负"),
    e("×", "乘号", "Multiply", EmojiCategory::MathUi, "times mul 乘"),
    e("÷", "除号", "Divide", EmojiCategory::MathUi, "div 除"),
    e("≈", "约等于", "Almost Equal", EmojiCategory::MathUi, "approx about 约等"),
    e("≠", "不等于", "Not Equal", EmojiCategory::MathUi, "neq diff 不等"),
    e("≡", "恒等于", "Identical To", EmojiCategory::MathUi, "equiv 恒等"),
    e("≤", "小于等于", "Less Than Equal", EmojiCategory::MathUi, "lte le 小于等于"),
    e("≥", "大于等于", "Greater Than Equal", EmojiCategory::MathUi, "gte ge 大于等于"),
    e("≪", "远小于", "Much Less Than", EmojiCategory::MathUi, "ll 远小"),
    e("≫", "远大于", "Much Greater Than", EmojiCategory::MathUi, "gg 远大"),
    e("∞", "无穷大", "Infinity", EmojiCategory::MathUi, "inf infinite 无限"),
    e("∑", "求和符号", "Summation", EmojiCategory::MathUi, "sum sigma 求和"),
    e("∏", "连乘符号", "Product", EmojiCategory::MathUi, "prod pi 连乘"),
    e("∫", "积分符号", "Integral", EmojiCategory::MathUi, "int calc 积分"),
    e("√", "平方根", "Square Root", EmojiCategory::MathUi, "sqrt root 根号"),
    e("∂", "偏导符号", "Partial Differential", EmojiCategory::MathUi, "diff partial 偏导"),
    e("∆", "增量符号", "Delta", EmojiCategory::MathUi, "delta change diff 变化量"),
    e("∇", "梯度算子", "Nabla", EmojiCategory::MathUi, "grad vector 梯度"),
    e("∈", "属于", "Element Of", EmojiCategory::MathUi, "in set 集合"),
    e("∉", "不属于", "Not Element Of", EmojiCategory::MathUi, "notin set"),
    e("⊂", "真子集", "Subset Of", EmojiCategory::MathUi, "subset set 子集"),
    e("∪", "并集", "Union", EmojiCategory::MathUi, "union or set 并集"),
    e("∩", "交集", "Intersection", EmojiCategory::MathUi, "inter and set 交集"),
    e("∅", "空集", "Empty Set", EmojiCategory::MathUi, "null empty void 空集"),
    e("∀", "对于任意", "For All", EmojiCategory::MathUi, "forall logic 任意"),
    e("∃", "存在", "There Exists", EmojiCategory::MathUi, "exists logic 存在"),
    e("π", "圆周率", "Pi", EmojiCategory::MathUi, "pi greek 3.14"),
    e("τ", "陶常数", "Tau", EmojiCategory::MathUi, "tau greek 6.28"),
    e("λ", "拉姆达", "Lambda", EmojiCategory::MathUi, "lambda fn 匿名函数"),
    e("μ", "微前缀", "Mu", EmojiCategory::MathUi, "micro us greek 微米 微秒"),
    e("Ω", "欧姆", "Omega", EmojiCategory::MathUi, "ohm greek 电阻"),
    e("°", "度数符号", "Degree", EmojiCategory::MathUi, "deg temp angle 温度 角度"),
    e("‰", "千分号", "Per Mille", EmojiCategory::MathUi, "permille 千分"),
    e("⌘", "命令键", "Command Key", EmojiCategory::MathUi, "cmd meta key 键帽"),
    e("⌥", "选项键", "Option Key", EmojiCategory::MathUi, "alt opt key"),
    e("⏎", "回车键符号", "Return Key", EmojiCategory::MathUi, "enter newline"),

    // --- Kaomoji (28) ---
    e("(=^･ω･^=)", "喵喵颜文字", "Cat Kaomoji", EmojiCategory::Kaomoji, "cat neko niridesk meow 猫娘 喵"),
    e("(ﾉ>ω<)ﾉ", "开心蹦哒", "Excited Jump", EmojiCategory::Kaomoji, "happy yay cute 开心 卖萌"),
    e("(๑•̀ㅂ•́)و✧", "元气加油", "Energetic Cheer", EmojiCategory::Kaomoji, "fight ok yes 加油 没问题"),
    e("¯\\_(ツ)_/¯", "耸肩摊手", "Shrug", EmojiCategory::Kaomoji, "dunno meh idk 摊手 无奈"),
    e("(´；ω；`)", "委屈哭哭", "Teary Sad", EmojiCategory::Kaomoji, "cry sad sorry 呜呜 委屈"),
    e("(づ￣ ³￣)づ", "抱抱亲亲", "Hug Kiss", EmojiCategory::Kaomoji, "hug love 抱抱 贴贴"),
    e("ヽ(•‿•)ノ", "张手欢迎", "Open Welcome", EmojiCategory::Kaomoji, "hi welcome yay 欢迎"),
    e("(｡•̀ᴗ-)✧", "wink眨眼", "Cute Wink", EmojiCategory::Kaomoji, "wink ok 眨眼"),
    e("(・ω・)", "歪头卖萌", "Curious Cat", EmojiCategory::Kaomoji, "cat huh look 好奇"),
    e("(/ω＼)", "害羞捂脸", "Shy Cover Face", EmojiCategory::Kaomoji, "shy blush 害羞 捂脸"),
    e("(°ー°〃)", "擦汗懵圈", "Sweat Drop", EmojiCategory::Kaomoji, "awkward sweat 汗"),
    e("(╯°□°）╯︵ ┻━┻", "掀桌", "Table Flip", EmojiCategory::Kaomoji, "angry rage flip 愤怒 掀桌"),
    e("┬─┬ ノ( ゜-゜ノ)", "放回桌子", "Put Table Back", EmojiCategory::Kaomoji, "calm fix table 冷静"),
    e("(¬_¬)", "斜眼看", "Side Eye", EmojiCategory::Kaomoji, "sus stare 嫌弃"),
    e("(￣▽￣)ノ", "打招呼", "Casual Wave", EmojiCategory::Kaomoji, "hi bye hello 你好"),
    e("(o´▽`o)ﾉ", "元气挥手", "Happy Wave", EmojiCategory::Kaomoji, "hi welcome 嗨"),
    e("(ง •̀_•́)ง", "握拳打气", "Determined Fist", EmojiCategory::Kaomoji, "fight go 冲呀"),
    e("(￣ω￣;)", "尴尬猫笑", "Awkward Cat Smile", EmojiCategory::Kaomoji, "oops sweat 尴尬"),
    e("(｡♥‿♥｡)", "爱心满满", "Heart Eyes Kaomoji", EmojiCategory::Kaomoji, "love adore 喜欢"),
    e("(つ✧ω✧)つ", "闪亮抱抱", "Sparkle Hug", EmojiCategory::Kaomoji, "hug love 贴贴"),
    e("(˘▾˘~)", "惬意摇摆", "Chill Vibe", EmojiCategory::Kaomoji, "relax music 惬意"),
    e("(－_－) zzZ", "呼呼大睡", "Sleepy Kaomoji", EmojiCategory::Kaomoji, "sleep night 晚安"),
    e("(｀・ω・´)", "认真竖耳", "Serious Alert", EmojiCategory::Kaomoji, "ready focus 认真"),
    e("(´･ω･`)", "小委屈", "Pouting Face", EmojiCategory::Kaomoji, "sad shy 失落"),
    e("(⊙_⊙)", "瞪眼震惊", "Wide Eyes Shock", EmojiCategory::Kaomoji, "shock omg 震惊"),
    e("ಠ_ಠ", "凝视", "Look of Disapproval", EmojiCategory::Kaomoji, "stare judge disapproving 盯着"),
    e("(っ˘ڡ˘ς)", "满足吃吃", "Yummy Happy", EmojiCategory::Kaomoji, "yum food 好吃"),
    e("(ﾉ´ヮ`)ﾉ*: ･ﾟ✧", "撒花庆祝", "Sparkle Throw", EmojiCategory::Kaomoji, "magic yay tada 撒花"),
];

/// Search [`EMOJI_TABLE`] across bilingual names, keywords, category hints, and exact glyph.
/// Zero heap allocation for the catalog; returns at most `limit` borrowed `&'static` entries.
pub fn search_emojis(query: &str, limit: usize) -> Vec<&'static EmojiEntry> {
    if limit == 0 {
        return Vec::new();
    }
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return EMOJI_TABLE.iter().take(limit).collect();
    }

    let tokens: Vec<String> = trimmed
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|t| !t.is_empty())
        .collect();
    if tokens.is_empty() {
        return EMOJI_TABLE.iter().take(limit).collect();
    }

    let mut scored: Vec<(u32, usize, &'static EmojiEntry)> = Vec::new();
    for (idx, entry) in EMOJI_TABLE.iter().enumerate() {
        let mut total = 0_u32;
        let mut matched_all = true;
        for tok in &tokens {
            let best = score_entry_token(entry, tok);
            if best == 0 {
                matched_all = false;
                break;
            }
            total = total.saturating_add(best);
        }
        if matched_all {
            scored.push((total, idx, entry));
        }
    }

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    scored
        .into_iter()
        .take(limit)
        .map(|(_, _, entry)| entry)
        .collect()
}

fn score_entry_token(entry: &EmojiEntry, tok_lower: &str) -> u32 {
    if entry.glyph == tok_lower {
        return 1000;
    }
    let zh_score = score_field(entry.name_zh, tok_lower, 320);
    let en_score = score_field(entry.name_en, tok_lower, 300);
    let kw_score = score_keywords(entry.keywords, tok_lower);
    let cat_score = score_keywords(entry.category.search_hint(), tok_lower) / 2;
    zh_score.max(en_score).max(kw_score).max(cat_score)
}

fn score_field(field: &str, tok_lower: &str, base: u32) -> u32 {
    let low = field.to_lowercase();
    if low == tok_lower {
        base + 120
    } else if low.starts_with(tok_lower) {
        base + 60
    } else if low.contains(tok_lower) {
        base
    } else {
        0
    }
}

fn score_keywords(keywords: &str, tok_lower: &str) -> u32 {
    let mut best = 0_u32;
    for kw in keywords.split_whitespace() {
        let low = kw.to_lowercase();
        let s = if low == tok_lower {
            280
        } else if low.starts_with(tok_lower) {
            220
        } else if low.contains(tok_lower) {
            160
        } else {
            0
        };
        if s > best {
            best = s;
        }
    }
    best
}
