//! One character for a letter and its accent.
//!
//! A snapshot row is one character per column, and every reader counts on that. A letter
//! followed by an accent of its own (`e`, U+0301) is two characters in one cell, so the
//! accent had no place in the row. Most such pairs exist as one character too, and that one
//! fits. File names from macOS are written this way.

/// `base` with `mark` on it as one character, where Unicode has one.
pub(crate) fn compose(base: char, mark: char) -> Option<char> {
    let (_, pairs) = PAIRS.iter().find(|(m, _)| *m == mark)?;
    let mut pairs = pairs.chars();
    while let (Some(from), Some(to)) = (pairs.next(), pairs.next()) {
        if from == base {
            return Some(to);
        }
    }
    None
}

/// Per mark, each character it joins followed by what they make: every pair whose canonical
/// composition (Unicode 15, NFC) is a single character. Python's `unicodedata` lists them.
#[rustfmt::skip]
const PAIRS: &[(char, &str)] = &[
    ('\u{0300}', "\
        AÀEÈIÌNǸOÒUÙWẀYỲaàeèiìnǹoòuùwẁyỳ¨῭ÂẦÊỀÔỒÜǛâầêềôồüǜĂẰăằĒḔēḕŌṐōṑƠỜơờƯỪưừΑᾺΕῈΗῊΙῚΟῸ\
        ΥῪΩῺαὰεὲηὴιὶοὸυὺωὼϊῒϋῢЕЀИЍеѐиѝἀἂἁἃἈἊἉἋἐἒἑἓἘἚἙἛἠἢἡἣἨἪἩἫἰἲἱἳἸἺἹἻὀὂὁὃὈὊὉὋὐὒὑὓὙὛὠὢὡὣ\
        ὨὪὩὫᾀᾂᾁᾃᾈᾊᾉᾋᾐᾒᾑᾓᾘᾚᾙᾛᾠᾢᾡᾣᾨᾪᾩᾫᾳᾲ᾿῍ῃῂῳῲ῾῝"),
    ('\u{0301}', "\
        AÁCĆEÉGǴIÍKḰLĹMḾNŃOÓPṔRŔSŚUÚWẂYÝZŹaácćeégǵiíkḱlĺmḿnńoópṕrŕsśuúwẃyýzź¨΅ÂẤÅǺÆǼÇḈÊẾ\
        ÏḮÔỐÕṌØǾÜǗâấåǻæǽçḉêếïḯôốõṍøǿüǘĂẮăắĒḖēḗŌṒōṓŨṸũṹƠỚơớƯỨưứΑΆΕΈΗΉΙΊΟΌΥΎΩΏαάεέηήιίοόυύ\
        ωώϊΐϋΰϒϓГЃКЌгѓкќἀἄἁἅἈἌἉἍἐἔἑἕἘἜἙἝἠἤἡἥἨἬἩἭἰἴἱἵἸἼἹἽὀὄὁὅὈὌὉὍὐὔὑὕὙὝὠὤὡὥὨὬὩὭᾀᾄᾁᾅᾈᾌᾉᾍᾐᾔ\
        ᾑᾕᾘᾜᾙᾝᾠᾤᾡᾥᾨᾬᾩᾭᾳᾴ᾿῎ῃῄῳῴ῾῞"),
    ('\u{0302}', "\
        AÂCĈEÊGĜHĤIÎJĴOÔSŜUÛWŴYŶZẐaâcĉeêgĝhĥiîjĵoôsŝuûwŵyŷzẑẠẬạậẸỆẹệỌỘọộ"),
    ('\u{0303}', "\
        AÃEẼIĨNÑOÕUŨVṼYỸaãeẽiĩnñoõuũvṽyỹÂẪÊỄÔỖâẫêễôỗĂẴăẵƠỠơỡƯỮưữ"),
    ('\u{0304}', "\
        AĀEĒGḠIĪOŌUŪYȲaāeēgḡiīoōuūyȳÄǞÆǢÕȬÖȪÜǕäǟæǣõȭöȫüǖǪǬǫǭȦǠȧǡȮȰȯȱΑᾹΙῙΥῩαᾱιῑυῡИӢУӮиӣуӯ\
        ḶḸḷḹṚṜṛṝ"),
    ('\u{0306}', "\
        AĂEĔGĞIĬOŎUŬaăeĕgğiĭoŏuŭȨḜȩḝΑᾸΙῘΥῨαᾰιῐυῠАӐЕӖЖӁИЙУЎаӑеӗжӂийуўẠẶạặ"),
    ('\u{0307}', "\
        AȦBḂCĊDḊEĖFḞGĠHḢIİMṀNṄOȮPṖRṘSṠTṪWẆXẊYẎZŻaȧbḃcċdḋeėfḟgġhḣmṁnṅoȯpṗrṙsṡtṫwẇxẋyẏzżŚṤ\
        śṥŠṦšṧſẛṢṨṣṩ"),
    ('\u{0308}', "\
        AÄEËHḦIÏOÖUÜWẄXẌYŸaäeëhḧiïoötẗuüwẅxẍyÿÕṎõṏŪṺūṻΙΪΥΫιϊυϋϒϔІЇАӒЕЁЖӜЗӞИӤОӦУӰЧӴЫӸЭӬаӓ\
        еёжӝзӟиӥоӧуӱчӵыӹэӭіїӘӚәӛӨӪөӫ"),
    ('\u{0309}', "\
        AẢEẺIỈOỎUỦYỶaảeẻiỉoỏuủyỷÂẨÊỂÔỔâẩêểôổĂẲăẳƠỞơởƯỬưử"),
    ('\u{030a}', "\
        AÅUŮaåuůwẘyẙ"),
    ('\u{030b}', "\
        OŐUŰoőuűУӲуӳ"),
    ('\u{030c}', "\
        AǍCČDĎEĚGǦHȞIǏKǨLĽNŇOǑRŘSŠTŤUǓZŽaǎcčdďeěgǧhȟiǐjǰkǩlľnňoǒrřsštťuǔzžÜǙüǚƷǮʒǯ"),
    ('\u{030f}', "\
        AȀEȄIȈOȌRȐUȔaȁeȅiȉoȍrȑuȕѴѶѵѷ"),
    ('\u{0311}', "\
        AȂEȆIȊOȎRȒUȖaȃeȇiȋoȏrȓuȗ"),
    ('\u{0313}', "\
        ΑἈΕἘΗἨΙἸΟὈΩὨαἀεἐηἠιἰοὀρῤυὐωὠᾳᾀᾼᾈῃᾐῌᾘῳᾠῼᾨ"),
    ('\u{0314}', "\
        ΑἉΕἙΗἩΙἹΟὉΡῬΥὙΩὩαἁεἑηἡιἱοὁρῥυὑωὡᾳᾁᾼᾉῃᾑῌᾙῳᾡῼᾩ"),
    ('\u{031b}', "\
        OƠUƯoơuưÒỜÓỚÕỠÙỪÚỨòờóớõỡùừúứŨỮũữỌỢọợỎỞỏởỤỰụựỦỬủử"),
    ('\u{0323}', "\
        AẠBḄDḌEẸHḤIỊKḲLḶMṂNṆOỌRṚSṢTṬUỤVṾWẈYỴZẒaạbḅdḍeẹhḥiịkḳlḷmṃnṇoọrṛsṣtṭuụvṿwẉyỵzẓÂẬÊỆ\
        ÔỘâậêệôộĂẶăặƠỢơợƯỰưựṠṨṡṩ"),
    ('\u{0324}', "\
        UṲuṳ"),
    ('\u{0325}', "\
        AḀaḁ"),
    ('\u{0326}', "\
        SȘTȚsștț"),
    ('\u{0327}', "\
        CÇDḐEȨGĢHḨKĶLĻNŅRŖSŞTŢcçdḑeȩgģhḩkķlļnņrŗsştţĆḈćḉĔḜĕḝ"),
    ('\u{0328}', "\
        AĄEĘIĮOǪUŲaąeęiįoǫuųŌǬōǭ"),
    ('\u{032d}', "\
        DḒEḘLḼNṊTṰUṶdḓeḙlḽnṋtṱuṷ"),
    ('\u{032e}', "\
        HḪhḫ"),
    ('\u{0330}', "\
        EḚIḬUṴeḛiḭuṵ"),
    ('\u{0331}', "\
        BḆDḎKḴLḺNṈRṞTṮZẔbḇdḏhẖkḵlḻnṉrṟtṯzẕ"),
    ('\u{0338}', "\
        <≮=≠>≯←↚→↛↔↮⇐⇍⇒⇏⇔⇎∃∄∈∉∋∌∣∤∥∦∼≁≃≄≅≇≈≉≍≭≡≢≤≰≥≱≲≴≳≵≶≸≷≹≺⊀≻⊁≼⋠≽⋡⊂⊄⊃⊅⊆⊈⊇⊉⊑⋢⊒⋣⊢⊬⊨⊭⊩⊮⊫⊯\
        ⊲⋪⊳⋫⊴⋬⊵⋭"),
    ('\u{0342}', "\
        ¨῁αᾶηῆιῖυῦωῶϊῗϋῧἀἆἁἇἈἎἉἏἠἦἡἧἨἮἩἯἰἶἱἷἸἾἹἿὐὖὑὗὙὟὠὦὡὧὨὮὩὯᾀᾆᾁᾇᾈᾎᾉᾏᾐᾖᾑᾗᾘᾞᾙᾟᾠᾦᾡᾧᾨᾮᾩᾯᾳᾷ\
        ᾿῏ῃῇῳῷ῾῟"),
    ('\u{0345}', "\
        ΑᾼΗῌΩῼάᾴήῄαᾳηῃωῳώῴἀᾀἁᾁἂᾂἃᾃἄᾄἅᾅἆᾆἇᾇἈᾈἉᾉἊᾊἋᾋἌᾌἍᾍἎᾎἏᾏἠᾐἡᾑἢᾒἣᾓἤᾔἥᾕἦᾖἧᾗἨᾘἩᾙἪᾚἫᾛἬᾜἭᾝἮᾞ\
        ἯᾟὠᾠὡᾡὢᾢὣᾣὤᾤὥᾥὦᾦὧᾧὨᾨὩᾩὪᾪὫᾫὬᾬὭᾭὮᾮὯᾯὰᾲὴῂὼῲᾶᾷῆῇῶῷ"),
    ('\u{3099}', "\
        うゔかがきぎくぐけげこごさざしじすずせぜそぞただちぢつづてでとどはばひびふぶへべほぼゝゞウヴカガキギクグケゲコゴサザシジスズセゼソゾタダチヂツヅテデトドハバヒビ\
        フブヘベホボワヷヰヸヱヹヲヺヽヾ"),
    ('\u{309a}', "\
        はぱひぴふぷへぺほぽハパヒピフプヘペホポ"),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_letter_and_its_accent_become_one_character() {
        assert_eq!(compose('e', '\u{301}'), Some('\u{e9}'));
        // Two marks on one letter, in either order, as Vietnamese has them.
        assert_eq!(compose('\u{ea}', '\u{323}'), Some('\u{1ec7}'));
        assert_eq!(compose('\u{1eb9}', '\u{302}'), Some('\u{1ec7}'));
        assert_eq!(compose('\u{304b}', '\u{3099}'), Some('\u{304c}'));
        assert_eq!(compose('x', '\u{301}'), None);
        assert_eq!(compose('\u{2764}', '\u{fe0f}'), None);
    }

    #[test]
    fn every_pair_is_whole() {
        for (mark, pairs) in PAIRS {
            assert_eq!(pairs.chars().count() % 2, 0, "{mark:?}");
            assert!(pairs.chars().all(|c| !c.is_whitespace() && c != *mark));
        }
    }
}
