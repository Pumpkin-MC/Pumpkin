use crate::pumpkin::plugin::{common::Locale as WitLocale, i18n::Host};
use crate::state::PluginHostState;
use pumpkin_util::translation::{Locale, add_translation_file, get_translation};

impl Host for PluginHostState {
    fn translate(&mut self, key: String, locale: WitLocale) -> wasmtime::Result<String> {
        let util_locale = from_wit_locale(locale);
        Ok(get_translation(&key, util_locale))
    }

    fn load_translations(
        &mut self,
        namespace: String,
        json: String,
        locale: WitLocale,
    ) -> wasmtime::Result<()> {
        let util_locale = from_wit_locale(locale);
        add_translation_file(namespace, json, util_locale);
        Ok(())
    }
}

macro_rules! locales {
    ($($name:ident,)*) => {
        const fn from_wit_locale(locale: WitLocale) -> Locale {
            match locale { $(WitLocale::$name => Locale::$name,)* }
        }

        pub(crate) const fn to_wit_locale(locale: Locale) -> WitLocale {
            match locale { $(Locale::$name => WitLocale::$name,)* }
        }
    };
}
locales! {
    AfZa, ArSa, AstEs, AzAz, BaRu, Bar, BeBy, BgBg, BrFr, Brb, BsBa, CaEs, CsCz, CyGb, DaDk,
    DeAt, DeCh, DeDe, ElGr, EnAu, EnCa, EnGb, EnNz, EnPt, EnUd, EnUs, Enp, Enws, EoUy, EsAr,
    EsCl, EsEc, EsEs, EsMx, EsUy, EsVe, Esan, EtEe, EuEs, FaIr, FiFi, FilPh, FoFo, FrCa,
    FrFr, FraDe, FurIt, FyNl, GaIe, GdGb, GlEs, HawUs, HeIl, HiIn, HrHr, HuHu, HyAm, IdId,
    IgNg, IoEn, IsIs, Isv, ItIt, JaJp, JboEn, KaGe, KkKz, KnIn, KoKr, Ksh, KwGb, LaLa, LbLu,
    LiLi, Lmo, LoLa, LolUs, LtLt, LvLv, Lzh, MkMk, MnMn, MsMy, MtMt, Nah, NdsDe, NlBe, NlNl,
    NnNo, NoNo, OcFr, Ovd, PlPl, PtBr, PtPt, QyaAa, RoRo, Rpr, RuRu, RyUa, SahSah, SeNo,
    SkSk, SlSi, SoSo, SqAl, SrCs, SrSp, SvSe, Sxu, Szl, TaIn, ThTh, TlPh, TlhAa, Tok, TrTr,
    TtRu, UkUa, ValEs, VecIt, ViVn, YiDe, YoNg, ZhCn, ZhHk, ZhTw, ZlmArab,
}
