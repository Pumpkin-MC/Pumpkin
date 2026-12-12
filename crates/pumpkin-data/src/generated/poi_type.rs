/* This file is generated. Do not edit manually. */
use crate::tag::{RegistryKey, Taggable};
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum PoiType {
    Armorer = 0u8,
    Butcher = 1u8,
    Cartographer = 2u8,
    Cleric = 3u8,
    Farmer = 4u8,
    Fisherman = 5u8,
    Fletcher = 6u8,
    Leatherworker = 7u8,
    Librarian = 8u8,
    Mason = 9u8,
    Shepherd = 10u8,
    Toolsmith = 11u8,
    Weaponsmith = 12u8,
    Home = 13u8,
    Meeting = 14u8,
    Beehive = 15u8,
    BeeNest = 16u8,
    NetherPortal = 17u8,
    Lodestone = 18u8,
    LightningRod = 19u8,
    TestInstance = 20u8,
}
static POI_TYPE_BY_STATE: phf::Map<u16, PoiType> = phf::phf_map! { 24948u16 => PoiType :: Armorer , 24949u16 => PoiType :: Armorer , 24950u16 => PoiType :: Armorer , 24951u16 => PoiType :: Armorer , 24952u16 => PoiType :: Armorer , 24953u16 => PoiType :: Armorer , 24954u16 => PoiType :: Armorer , 24955u16 => PoiType :: Armorer , 24940u16 => PoiType :: Butcher , 24941u16 => PoiType :: Butcher , 24942u16 => PoiType :: Butcher , 24943u16 => PoiType :: Butcher , 24944u16 => PoiType :: Butcher , 24945u16 => PoiType :: Butcher , 24946u16 => PoiType :: Butcher , 24947u16 => PoiType :: Butcher , 24956u16 => PoiType :: Cartographer , 11599u16 => PoiType :: Cleric , 11600u16 => PoiType :: Cleric , 11601u16 => PoiType :: Cleric , 11602u16 => PoiType :: Cleric , 11603u16 => PoiType :: Cleric , 11604u16 => PoiType :: Cleric , 11605u16 => PoiType :: Cleric , 11606u16 => PoiType :: Cleric , 25929u16 => PoiType :: Farmer , 25930u16 => PoiType :: Farmer , 25931u16 => PoiType :: Farmer , 25932u16 => PoiType :: Farmer , 25933u16 => PoiType :: Farmer , 25934u16 => PoiType :: Farmer , 25935u16 => PoiType :: Farmer , 25936u16 => PoiType :: Farmer , 25937u16 => PoiType :: Farmer , 24928u16 => PoiType :: Fisherman , 24929u16 => PoiType :: Fisherman , 24930u16 => PoiType :: Fisherman , 24931u16 => PoiType :: Fisherman , 24932u16 => PoiType :: Fisherman , 24933u16 => PoiType :: Fisherman , 24934u16 => PoiType :: Fisherman , 24935u16 => PoiType :: Fisherman , 24936u16 => PoiType :: Fisherman , 24937u16 => PoiType :: Fisherman , 24938u16 => PoiType :: Fisherman , 24939u16 => PoiType :: Fisherman , 24957u16 => PoiType :: Fletcher , 11607u16 => PoiType :: Leatherworker , 11608u16 => PoiType :: Leatherworker , 11609u16 => PoiType :: Leatherworker , 11610u16 => PoiType :: Leatherworker , 11611u16 => PoiType :: Leatherworker , 11612u16 => PoiType :: Leatherworker , 11613u16 => PoiType :: Leatherworker , 11614u16 => PoiType :: Leatherworker , 24970u16 => PoiType :: Librarian , 24971u16 => PoiType :: Librarian , 24972u16 => PoiType :: Librarian , 24973u16 => PoiType :: Librarian , 24974u16 => PoiType :: Librarian , 24975u16 => PoiType :: Librarian , 24976u16 => PoiType :: Librarian , 24977u16 => PoiType :: Librarian , 24978u16 => PoiType :: Librarian , 24979u16 => PoiType :: Librarian , 24980u16 => PoiType :: Librarian , 24981u16 => PoiType :: Librarian , 24982u16 => PoiType :: Librarian , 24983u16 => PoiType :: Librarian , 24984u16 => PoiType :: Librarian , 24985u16 => PoiType :: Librarian , 24987u16 => PoiType :: Mason , 24988u16 => PoiType :: Mason , 24989u16 => PoiType :: Mason , 24990u16 => PoiType :: Mason , 24924u16 => PoiType :: Shepherd , 24925u16 => PoiType :: Shepherd , 24926u16 => PoiType :: Shepherd , 24927u16 => PoiType :: Shepherd , 24986u16 => PoiType :: Toolsmith , 24958u16 => PoiType :: Weaponsmith , 24959u16 => PoiType :: Weaponsmith , 24960u16 => PoiType :: Weaponsmith , 24961u16 => PoiType :: Weaponsmith , 24962u16 => PoiType :: Weaponsmith , 24963u16 => PoiType :: Weaponsmith , 24964u16 => PoiType :: Weaponsmith , 24965u16 => PoiType :: Weaponsmith , 24966u16 => PoiType :: Weaponsmith , 24967u16 => PoiType :: Weaponsmith , 24968u16 => PoiType :: Weaponsmith , 24969u16 => PoiType :: Weaponsmith , 2030u16 => PoiType :: Home , 2032u16 => PoiType :: Home , 2034u16 => PoiType :: Home , 2036u16 => PoiType :: Home , 2038u16 => PoiType :: Home , 2040u16 => PoiType :: Home , 2042u16 => PoiType :: Home , 2044u16 => PoiType :: Home , 2046u16 => PoiType :: Home , 2048u16 => PoiType :: Home , 2050u16 => PoiType :: Home , 2052u16 => PoiType :: Home , 2054u16 => PoiType :: Home , 2056u16 => PoiType :: Home , 2058u16 => PoiType :: Home , 2060u16 => PoiType :: Home , 2062u16 => PoiType :: Home , 2064u16 => PoiType :: Home , 2066u16 => PoiType :: Home , 2068u16 => PoiType :: Home , 2070u16 => PoiType :: Home , 2072u16 => PoiType :: Home , 2074u16 => PoiType :: Home , 2076u16 => PoiType :: Home , 2078u16 => PoiType :: Home , 2080u16 => PoiType :: Home , 2082u16 => PoiType :: Home , 2084u16 => PoiType :: Home , 2086u16 => PoiType :: Home , 2088u16 => PoiType :: Home , 2090u16 => PoiType :: Home , 2092u16 => PoiType :: Home , 2094u16 => PoiType :: Home , 2096u16 => PoiType :: Home , 2098u16 => PoiType :: Home , 2100u16 => PoiType :: Home , 2102u16 => PoiType :: Home , 2104u16 => PoiType :: Home , 2106u16 => PoiType :: Home , 2108u16 => PoiType :: Home , 2110u16 => PoiType :: Home , 2112u16 => PoiType :: Home , 2114u16 => PoiType :: Home , 2116u16 => PoiType :: Home , 2118u16 => PoiType :: Home , 2120u16 => PoiType :: Home , 2122u16 => PoiType :: Home , 2124u16 => PoiType :: Home , 2126u16 => PoiType :: Home , 2128u16 => PoiType :: Home , 2130u16 => PoiType :: Home , 2132u16 => PoiType :: Home , 2134u16 => PoiType :: Home , 2136u16 => PoiType :: Home , 2138u16 => PoiType :: Home , 2140u16 => PoiType :: Home , 2142u16 => PoiType :: Home , 2144u16 => PoiType :: Home , 2146u16 => PoiType :: Home , 2148u16 => PoiType :: Home , 2150u16 => PoiType :: Home , 2152u16 => PoiType :: Home , 2154u16 => PoiType :: Home , 2156u16 => PoiType :: Home , 2158u16 => PoiType :: Home , 2160u16 => PoiType :: Home , 2162u16 => PoiType :: Home , 2164u16 => PoiType :: Home , 2166u16 => PoiType :: Home , 2168u16 => PoiType :: Home , 2170u16 => PoiType :: Home , 2172u16 => PoiType :: Home , 2174u16 => PoiType :: Home , 2176u16 => PoiType :: Home , 2178u16 => PoiType :: Home , 2180u16 => PoiType :: Home , 2182u16 => PoiType :: Home , 2184u16 => PoiType :: Home , 2186u16 => PoiType :: Home , 2188u16 => PoiType :: Home , 2190u16 => PoiType :: Home , 2192u16 => PoiType :: Home , 2194u16 => PoiType :: Home , 2196u16 => PoiType :: Home , 2198u16 => PoiType :: Home , 2200u16 => PoiType :: Home , 2202u16 => PoiType :: Home , 2204u16 => PoiType :: Home , 2206u16 => PoiType :: Home , 2208u16 => PoiType :: Home , 2210u16 => PoiType :: Home , 2212u16 => PoiType :: Home , 2214u16 => PoiType :: Home , 2216u16 => PoiType :: Home , 2218u16 => PoiType :: Home , 2220u16 => PoiType :: Home , 2222u16 => PoiType :: Home , 2224u16 => PoiType :: Home , 2226u16 => PoiType :: Home , 2228u16 => PoiType :: Home , 2230u16 => PoiType :: Home , 2232u16 => PoiType :: Home , 2234u16 => PoiType :: Home , 2236u16 => PoiType :: Home , 2238u16 => PoiType :: Home , 2240u16 => PoiType :: Home , 2242u16 => PoiType :: Home , 2244u16 => PoiType :: Home , 2246u16 => PoiType :: Home , 2248u16 => PoiType :: Home , 2250u16 => PoiType :: Home , 2252u16 => PoiType :: Home , 2254u16 => PoiType :: Home , 2256u16 => PoiType :: Home , 2258u16 => PoiType :: Home , 2260u16 => PoiType :: Home , 2262u16 => PoiType :: Home , 2264u16 => PoiType :: Home , 2266u16 => PoiType :: Home , 2268u16 => PoiType :: Home , 2270u16 => PoiType :: Home , 2272u16 => PoiType :: Home , 2274u16 => PoiType :: Home , 2276u16 => PoiType :: Home , 2278u16 => PoiType :: Home , 2280u16 => PoiType :: Home , 2282u16 => PoiType :: Home , 2284u16 => PoiType :: Home , 24991u16 => PoiType :: Meeting , 24992u16 => PoiType :: Meeting , 24993u16 => PoiType :: Meeting , 24994u16 => PoiType :: Meeting , 24995u16 => PoiType :: Meeting , 24996u16 => PoiType :: Meeting , 24997u16 => PoiType :: Meeting , 24998u16 => PoiType :: Meeting , 24999u16 => PoiType :: Meeting , 25000u16 => PoiType :: Meeting , 25001u16 => PoiType :: Meeting , 25002u16 => PoiType :: Meeting , 25003u16 => PoiType :: Meeting , 25004u16 => PoiType :: Meeting , 25005u16 => PoiType :: Meeting , 25006u16 => PoiType :: Meeting , 25007u16 => PoiType :: Meeting , 25008u16 => PoiType :: Meeting , 25009u16 => PoiType :: Meeting , 25010u16 => PoiType :: Meeting , 25011u16 => PoiType :: Meeting , 25012u16 => PoiType :: Meeting , 25013u16 => PoiType :: Meeting , 25014u16 => PoiType :: Meeting , 25015u16 => PoiType :: Meeting , 25016u16 => PoiType :: Meeting , 25017u16 => PoiType :: Meeting , 25018u16 => PoiType :: Meeting , 25019u16 => PoiType :: Meeting , 25020u16 => PoiType :: Meeting , 25021u16 => PoiType :: Meeting , 25022u16 => PoiType :: Meeting , 25978u16 => PoiType :: Beehive , 25979u16 => PoiType :: Beehive , 25980u16 => PoiType :: Beehive , 25981u16 => PoiType :: Beehive , 25982u16 => PoiType :: Beehive , 25983u16 => PoiType :: Beehive , 25984u16 => PoiType :: Beehive , 25985u16 => PoiType :: Beehive , 25986u16 => PoiType :: Beehive , 25987u16 => PoiType :: Beehive , 25988u16 => PoiType :: Beehive , 25989u16 => PoiType :: Beehive , 25990u16 => PoiType :: Beehive , 25991u16 => PoiType :: Beehive , 25992u16 => PoiType :: Beehive , 25993u16 => PoiType :: Beehive , 25994u16 => PoiType :: Beehive , 25995u16 => PoiType :: Beehive , 25996u16 => PoiType :: Beehive , 25997u16 => PoiType :: Beehive , 25998u16 => PoiType :: Beehive , 25999u16 => PoiType :: Beehive , 26000u16 => PoiType :: Beehive , 26001u16 => PoiType :: Beehive , 25954u16 => PoiType :: BeeNest , 25955u16 => PoiType :: BeeNest , 25956u16 => PoiType :: BeeNest , 25957u16 => PoiType :: BeeNest , 25958u16 => PoiType :: BeeNest , 25959u16 => PoiType :: BeeNest , 25960u16 => PoiType :: BeeNest , 25961u16 => PoiType :: BeeNest , 25962u16 => PoiType :: BeeNest , 25963u16 => PoiType :: BeeNest , 25964u16 => PoiType :: BeeNest , 25965u16 => PoiType :: BeeNest , 25966u16 => PoiType :: BeeNest , 25967u16 => PoiType :: BeeNest , 25968u16 => PoiType :: BeeNest , 25969u16 => PoiType :: BeeNest , 25970u16 => PoiType :: BeeNest , 25971u16 => PoiType :: BeeNest , 25972u16 => PoiType :: BeeNest , 25973u16 => PoiType :: BeeNest , 25974u16 => PoiType :: BeeNest , 25975u16 => PoiType :: BeeNest , 25976u16 => PoiType :: BeeNest , 25977u16 => PoiType :: BeeNest , 9100u16 => PoiType :: NetherPortal , 9101u16 => PoiType :: NetherPortal , 26016u16 => PoiType :: Lodestone , 35450u16 => PoiType :: LightningRod , 35451u16 => PoiType :: LightningRod , 35452u16 => PoiType :: LightningRod , 35453u16 => PoiType :: LightningRod , 35454u16 => PoiType :: LightningRod , 35455u16 => PoiType :: LightningRod , 35456u16 => PoiType :: LightningRod , 35457u16 => PoiType :: LightningRod , 35458u16 => PoiType :: LightningRod , 35459u16 => PoiType :: LightningRod , 35460u16 => PoiType :: LightningRod , 35461u16 => PoiType :: LightningRod , 35462u16 => PoiType :: LightningRod , 35463u16 => PoiType :: LightningRod , 35464u16 => PoiType :: LightningRod , 35465u16 => PoiType :: LightningRod , 35466u16 => PoiType :: LightningRod , 35467u16 => PoiType :: LightningRod , 35468u16 => PoiType :: LightningRod , 35469u16 => PoiType :: LightningRod , 35470u16 => PoiType :: LightningRod , 35471u16 => PoiType :: LightningRod , 35472u16 => PoiType :: LightningRod , 35473u16 => PoiType :: LightningRod , 35474u16 => PoiType :: LightningRod , 35475u16 => PoiType :: LightningRod , 35476u16 => PoiType :: LightningRod , 35477u16 => PoiType :: LightningRod , 35478u16 => PoiType :: LightningRod , 35479u16 => PoiType :: LightningRod , 35480u16 => PoiType :: LightningRod , 35481u16 => PoiType :: LightningRod , 35482u16 => PoiType :: LightningRod , 35483u16 => PoiType :: LightningRod , 35484u16 => PoiType :: LightningRod , 35485u16 => PoiType :: LightningRod , 35486u16 => PoiType :: LightningRod , 35487u16 => PoiType :: LightningRod , 35488u16 => PoiType :: LightningRod , 35489u16 => PoiType :: LightningRod , 35490u16 => PoiType :: LightningRod , 35491u16 => PoiType :: LightningRod , 35492u16 => PoiType :: LightningRod , 35493u16 => PoiType :: LightningRod , 35494u16 => PoiType :: LightningRod , 35495u16 => PoiType :: LightningRod , 35496u16 => PoiType :: LightningRod , 35497u16 => PoiType :: LightningRod , 35498u16 => PoiType :: LightningRod , 35499u16 => PoiType :: LightningRod , 35500u16 => PoiType :: LightningRod , 35501u16 => PoiType :: LightningRod , 35502u16 => PoiType :: LightningRod , 35503u16 => PoiType :: LightningRod , 35504u16 => PoiType :: LightningRod , 35505u16 => PoiType :: LightningRod , 35506u16 => PoiType :: LightningRod , 35507u16 => PoiType :: LightningRod , 35508u16 => PoiType :: LightningRod , 35509u16 => PoiType :: LightningRod , 35510u16 => PoiType :: LightningRod , 35511u16 => PoiType :: LightningRod , 35512u16 => PoiType :: LightningRod , 35513u16 => PoiType :: LightningRod , 35514u16 => PoiType :: LightningRod , 35515u16 => PoiType :: LightningRod , 35516u16 => PoiType :: LightningRod , 35517u16 => PoiType :: LightningRod , 35518u16 => PoiType :: LightningRod , 35519u16 => PoiType :: LightningRod , 35520u16 => PoiType :: LightningRod , 35521u16 => PoiType :: LightningRod , 35522u16 => PoiType :: LightningRod , 35523u16 => PoiType :: LightningRod , 35524u16 => PoiType :: LightningRod , 35525u16 => PoiType :: LightningRod , 35526u16 => PoiType :: LightningRod , 35527u16 => PoiType :: LightningRod , 35528u16 => PoiType :: LightningRod , 35529u16 => PoiType :: LightningRod , 35530u16 => PoiType :: LightningRod , 35531u16 => PoiType :: LightningRod , 35532u16 => PoiType :: LightningRod , 35533u16 => PoiType :: LightningRod , 35534u16 => PoiType :: LightningRod , 35535u16 => PoiType :: LightningRod , 35536u16 => PoiType :: LightningRod , 35537u16 => PoiType :: LightningRod , 35538u16 => PoiType :: LightningRod , 35539u16 => PoiType :: LightningRod , 35540u16 => PoiType :: LightningRod , 35541u16 => PoiType :: LightningRod , 35542u16 => PoiType :: LightningRod , 35543u16 => PoiType :: LightningRod , 35544u16 => PoiType :: LightningRod , 35545u16 => PoiType :: LightningRod , 35546u16 => PoiType :: LightningRod , 35547u16 => PoiType :: LightningRod , 35548u16 => PoiType :: LightningRod , 35549u16 => PoiType :: LightningRod , 35550u16 => PoiType :: LightningRod , 35551u16 => PoiType :: LightningRod , 35552u16 => PoiType :: LightningRod , 35553u16 => PoiType :: LightningRod , 35554u16 => PoiType :: LightningRod , 35555u16 => PoiType :: LightningRod , 35556u16 => PoiType :: LightningRod , 35557u16 => PoiType :: LightningRod , 35558u16 => PoiType :: LightningRod , 35559u16 => PoiType :: LightningRod , 35560u16 => PoiType :: LightningRod , 35561u16 => PoiType :: LightningRod , 35562u16 => PoiType :: LightningRod , 35563u16 => PoiType :: LightningRod , 35564u16 => PoiType :: LightningRod , 35565u16 => PoiType :: LightningRod , 35566u16 => PoiType :: LightningRod , 35567u16 => PoiType :: LightningRod , 35568u16 => PoiType :: LightningRod , 35569u16 => PoiType :: LightningRod , 35570u16 => PoiType :: LightningRod , 35571u16 => PoiType :: LightningRod , 35572u16 => PoiType :: LightningRod , 35573u16 => PoiType :: LightningRod , 35574u16 => PoiType :: LightningRod , 35575u16 => PoiType :: LightningRod , 35576u16 => PoiType :: LightningRod , 35577u16 => PoiType :: LightningRod , 35578u16 => PoiType :: LightningRod , 35579u16 => PoiType :: LightningRod , 35580u16 => PoiType :: LightningRod , 35581u16 => PoiType :: LightningRod , 35582u16 => PoiType :: LightningRod , 35583u16 => PoiType :: LightningRod , 35584u16 => PoiType :: LightningRod , 35585u16 => PoiType :: LightningRod , 35586u16 => PoiType :: LightningRod , 35587u16 => PoiType :: LightningRod , 35588u16 => PoiType :: LightningRod , 35589u16 => PoiType :: LightningRod , 35590u16 => PoiType :: LightningRod , 35591u16 => PoiType :: LightningRod , 35592u16 => PoiType :: LightningRod , 35593u16 => PoiType :: LightningRod , 35594u16 => PoiType :: LightningRod , 35595u16 => PoiType :: LightningRod , 35596u16 => PoiType :: LightningRod , 35597u16 => PoiType :: LightningRod , 35598u16 => PoiType :: LightningRod , 35599u16 => PoiType :: LightningRod , 35600u16 => PoiType :: LightningRod , 35601u16 => PoiType :: LightningRod , 35602u16 => PoiType :: LightningRod , 35603u16 => PoiType :: LightningRod , 35604u16 => PoiType :: LightningRod , 35605u16 => PoiType :: LightningRod , 35606u16 => PoiType :: LightningRod , 35607u16 => PoiType :: LightningRod , 35608u16 => PoiType :: LightningRod , 35609u16 => PoiType :: LightningRod , 35610u16 => PoiType :: LightningRod , 35611u16 => PoiType :: LightningRod , 35612u16 => PoiType :: LightningRod , 35613u16 => PoiType :: LightningRod , 35614u16 => PoiType :: LightningRod , 35615u16 => PoiType :: LightningRod , 35616u16 => PoiType :: LightningRod , 35617u16 => PoiType :: LightningRod , 35618u16 => PoiType :: LightningRod , 35619u16 => PoiType :: LightningRod , 35620u16 => PoiType :: LightningRod , 35621u16 => PoiType :: LightningRod , 35622u16 => PoiType :: LightningRod , 35623u16 => PoiType :: LightningRod , 35624u16 => PoiType :: LightningRod , 35625u16 => PoiType :: LightningRod , 35626u16 => PoiType :: LightningRod , 35627u16 => PoiType :: LightningRod , 35628u16 => PoiType :: LightningRod , 35629u16 => PoiType :: LightningRod , 35630u16 => PoiType :: LightningRod , 35631u16 => PoiType :: LightningRod , 35632u16 => PoiType :: LightningRod , 35633u16 => PoiType :: LightningRod , 35634u16 => PoiType :: LightningRod , 35635u16 => PoiType :: LightningRod , 35636u16 => PoiType :: LightningRod , 35637u16 => PoiType :: LightningRod , 35638u16 => PoiType :: LightningRod , 35639u16 => PoiType :: LightningRod , 35640u16 => PoiType :: LightningRod , 35641u16 => PoiType :: LightningRod , 25928u16 => PoiType :: TestInstance , };
impl PoiType {
    pub const ALL: &'static [Self] = &[
        Self::Armorer,
        Self::Butcher,
        Self::Cartographer,
        Self::Cleric,
        Self::Farmer,
        Self::Fisherman,
        Self::Fletcher,
        Self::Leatherworker,
        Self::Librarian,
        Self::Mason,
        Self::Shepherd,
        Self::Toolsmith,
        Self::Weaponsmith,
        Self::Home,
        Self::Meeting,
        Self::Beehive,
        Self::BeeNest,
        Self::NetherPortal,
        Self::Lodestone,
        Self::LightningRod,
        Self::TestInstance,
    ];
    #[must_use]
    pub const fn id(self) -> u8 {
        self as u8
    }
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Armorer => "armorer",
            Self::Butcher => "butcher",
            Self::Cartographer => "cartographer",
            Self::Cleric => "cleric",
            Self::Farmer => "farmer",
            Self::Fisherman => "fisherman",
            Self::Fletcher => "fletcher",
            Self::Leatherworker => "leatherworker",
            Self::Librarian => "librarian",
            Self::Mason => "mason",
            Self::Shepherd => "shepherd",
            Self::Toolsmith => "toolsmith",
            Self::Weaponsmith => "weaponsmith",
            Self::Home => "home",
            Self::Meeting => "meeting",
            Self::Beehive => "beehive",
            Self::BeeNest => "bee_nest",
            Self::NetherPortal => "nether_portal",
            Self::Lodestone => "lodestone",
            Self::LightningRod => "lightning_rod",
            Self::TestInstance => "test_instance",
        }
    }
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "armorer" | "minecraft:armorer" => Some(Self::Armorer),
            "butcher" | "minecraft:butcher" => Some(Self::Butcher),
            "cartographer" | "minecraft:cartographer" => Some(Self::Cartographer),
            "cleric" | "minecraft:cleric" => Some(Self::Cleric),
            "farmer" | "minecraft:farmer" => Some(Self::Farmer),
            "fisherman" | "minecraft:fisherman" => Some(Self::Fisherman),
            "fletcher" | "minecraft:fletcher" => Some(Self::Fletcher),
            "leatherworker" | "minecraft:leatherworker" => Some(Self::Leatherworker),
            "librarian" | "minecraft:librarian" => Some(Self::Librarian),
            "mason" | "minecraft:mason" => Some(Self::Mason),
            "shepherd" | "minecraft:shepherd" => Some(Self::Shepherd),
            "toolsmith" | "minecraft:toolsmith" => Some(Self::Toolsmith),
            "weaponsmith" | "minecraft:weaponsmith" => Some(Self::Weaponsmith),
            "home" | "minecraft:home" => Some(Self::Home),
            "meeting" | "minecraft:meeting" => Some(Self::Meeting),
            "beehive" | "minecraft:beehive" => Some(Self::Beehive),
            "bee_nest" | "minecraft:bee_nest" => Some(Self::BeeNest),
            "nether_portal" | "minecraft:nether_portal" => Some(Self::NetherPortal),
            "lodestone" | "minecraft:lodestone" => Some(Self::Lodestone),
            "lightning_rod" | "minecraft:lightning_rod" => Some(Self::LightningRod),
            "test_instance" | "minecraft:test_instance" => Some(Self::TestInstance),
            _ => None,
        }
    }
    #[must_use]
    pub const fn max_tickets(self) -> i32 {
        match self {
            Self::Armorer => 1i32,
            Self::Butcher => 1i32,
            Self::Cartographer => 1i32,
            Self::Cleric => 1i32,
            Self::Farmer => 1i32,
            Self::Fisherman => 1i32,
            Self::Fletcher => 1i32,
            Self::Leatherworker => 1i32,
            Self::Librarian => 1i32,
            Self::Mason => 1i32,
            Self::Shepherd => 1i32,
            Self::Toolsmith => 1i32,
            Self::Weaponsmith => 1i32,
            Self::Home => 1i32,
            Self::Meeting => 32i32,
            Self::Beehive => 0i32,
            Self::BeeNest => 0i32,
            Self::NetherPortal => 0i32,
            Self::Lodestone => 0i32,
            Self::LightningRod => 0i32,
            Self::TestInstance => 0i32,
        }
    }
    #[must_use]
    pub const fn valid_range(self) -> i32 {
        match self {
            Self::Armorer => 1i32,
            Self::Butcher => 1i32,
            Self::Cartographer => 1i32,
            Self::Cleric => 1i32,
            Self::Farmer => 1i32,
            Self::Fisherman => 1i32,
            Self::Fletcher => 1i32,
            Self::Leatherworker => 1i32,
            Self::Librarian => 1i32,
            Self::Mason => 1i32,
            Self::Shepherd => 1i32,
            Self::Toolsmith => 1i32,
            Self::Weaponsmith => 1i32,
            Self::Home => 1i32,
            Self::Meeting => 6i32,
            Self::Beehive => 1i32,
            Self::BeeNest => 1i32,
            Self::NetherPortal => 1i32,
            Self::Lodestone => 1i32,
            Self::LightningRod => 1i32,
            Self::TestInstance => 1i32,
        }
    }
    #[must_use]
    pub fn from_state_id(state_id: u16) -> Option<Self> {
        POI_TYPE_BY_STATE.get(&state_id).copied()
    }
}
impl Taggable for PoiType {
    #[inline]
    fn tag_key() -> RegistryKey {
        RegistryKey::PointOfInterestType
    }
    #[inline]
    fn registry_key(&self) -> &str {
        self.name()
    }
    #[inline]
    fn registry_id(&self) -> u16 {
        u16::from(self.id())
    }
}
