# Local Achievements Arabic

**Unofficial Arabic Localization by Z9IP**

![Local Achievements](assets/banner.png)

[English](#english) · [العربية](#العربية) · [Download Latest Release](https://github.com/Z9IP/local-achievements-ar/releases/latest) · [Support Z9IP on Ko-fi](https://ko-fi.com/z9ip_)

---

## English

### About

**Local Achievements** is originally developed by **[Kindeeer](https://github.com/Kindeeer)** ([Kindeeer/local-achievements](https://github.com/Kindeeer/local-achievements)). It keeps GTA VI achievement progress, a 100% checklist, and an interactive map of Leonida locally on your PC (for VODKA, LarpCity, and compatible builds) with no account or network required.

**Local Achievements Arabic** is an **unofficial Arabic localization fork** built on **v3.1.0** for **Windows x86_64**, maintained by **Z9IP**. It adds full Arabic (`ar`) language support directly inside `local_achievements.dll` while keeping all 13 original languages and all original mod functionality intact.

### Features

- **Full Arabic User Interface:** Menus, settings, welcome screen, button prompts, confirmations, and alerts.
- **Arabic Achievements:** All 55 built-in achievement names and descriptions translated into Arabic.
- **Arabic 100% Checklist:** Sections, activities, counters, progress statuses, and missable hints.
- **Arabic Map Support:** Map layers, vehicle/animal categories, safe/door code hints, and location descriptions.
- **Right-to-Left (RTL) & Arabic Contextual Shaping:** Powered by **Windows Uniscribe** (`usp10.dll`: `ScriptStringAnalyse`, `ScriptString_pSize`, `ScriptStringOut`, `ScriptStringFree`) for accurate text width measurement, line wrapping, diacritic-safe truncation, and BiDi rendering.
- **Mixed Text Support:** Clean handling of mixed Arabic, English, numbers, and punctuation.
- **In-Mod Attribution:** An **About & Credits** section in Settings displaying **Kindeeer** (Original Developer), **Z9IP** (Arabic Localization & Maintenance), and the AI disclosure.
- **All 13 Original Languages Preserved:** English, Polish, German, French, Italian, Spanish, Portuguese, Russian, Japanese, Korean, Simplified Chinese, Traditional Chinese, and Turkish remain untouched.
- **No Extra Files Required:** Everything for Arabic localization lives inside `local_achievements.dll`; the original `local_achievements.pak` works as-is.

### Installation

1. Locate your game's `mods` folder and back up your existing `local_achievements.dll` if present.
2. Download `local_achievements.dll` from the [Releases page](https://github.com/Z9IP/local-achievements-ar/releases).
3. Copy `local_achievements.dll` into your `mods` folder, replacing the old DLL.
4. Keep your original `local_achievements.pak` beside `local_achievements.dll` as-is — **it does not need to be modified or replaced for Arabic localization**.
5. Launch the game, open the Achievements overlay (`F7` by default, or your configured key/pad button), go to **Settings → Language**, and select **العربية**.

### Compatibility

- **Base version:** `v3.1.0`
- **Architecture:** Windows `x86_64` (`0x8664`)
- **Original project:** [Kindeeer/local-achievements](https://github.com/Kindeeer/local-achievements)
- **Arabic localization:** **Z9IP**

> **Verification Note:** Unit tests (`cargo test --workspace --locked -- --test-threads=1`) and generated UI previews (`tests::preview`, `tests::preview_map`, `tests::the_welcome_window_is_painted`) have been verified against the `v3.1.0` codebase. Live in-game DLL injection on a running game build was not executed in the build environment, and other versions beyond `v3.1.0` have not been tested.

### Support This Project

Enjoying the Arabic localization?

Your support helps **Z9IP** continue maintaining, improving, and expanding this project.

Support **Z9IP** on Ko-fi:

[![Support Z9IP on Ko-fi](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/z9ip_)

[https://ko-fi.com/z9ip_](https://ko-fi.com/z9ip_)

### Credits

- **Original Developer:** [Kindeeer](https://github.com/Kindeeer) — [Kindeeer/local-achievements](https://github.com/Kindeeer/local-achievements)
- **Arabic Localization & Maintenance:** **Z9IP**

See [CREDITS.md](CREDITS.md) for full attribution details.

### AI Disclosure

This Arabic localization was developed with assistance from AI tools, including Google Antigravity and Gemini. AI assistance was used for translation, localization, code modifications, Arabic RTL support, and testing assistance.

### License

The original project is licensed under the **GNU General Public License v3.0 or later (`GPL-3.0-or-later`)**.
This modified Arabic localization fork preserves the same license and terms. See [LICENSE](LICENSE) and the [original repository](https://github.com/Kindeeer/local-achievements) for details.

---

## العربية

### نبذة عن المشروع

المشروع الأصلي **Local Achievements** من تطوير **[Kindeeer](https://github.com/Kindeeer)** ([Kindeeer/local-achievements](https://github.com/Kindeeer/local-achievements))، ويحفظ تقدم إنجازات GTA VI وقائمة 100% وخريطة ليونيدا التفاعلية محلياً على جهازك فقط (لنسخ VODKA وLarpCity والإصدارات المتوافقة) دون حساب أو اتصال بالشبكة.

**Local Achievements Arabic** هو **نسخة تعريب عربية غير رسمية** مبنية على الإصدار **v3.1.0** لمعمارية **Windows x86_64**، من إعداد وصيانة **Z9IP**. يضيف هذا المشروع دعم اللغة العربية (`ar`) مباشرة داخل ملف `local_achievements.dll` مع الحفاظ على جميع اللغات الـ 13 الأصلية وجميع وظائف المود دون تغيير.

### المزايا

- **واجهة مستخدم عربية كاملة:** القوائم، الإعدادات، شاشة الترحيب، تلميحات الأزرار، رسائل التأكيد والتنبيهات.
- **الإنجازات بالعربية:** تعريب أسماء وأوصاف جميع الإنجازات الـ 55 المدمجة.
- **قائمة 100% بالعربية:** الأقسام، الأنشطة، العدادات، حالات التقدم، وتنبيهات المهام القابلة للفوات.
- **دعم الخريطة بالعربية:** أسماء طبقات الخريطة، فئات المركبات والحيوانات، تلميحات رموز الخزائن والأبواب، وأوصاف المواقع.
- **اتجاه اليمين إلى اليسار (RTL) وتشكيل الحروف العربية:** عبر **Windows Uniscribe** (`usp10.dll`: `ScriptStringAnalyse`, `ScriptString_pSize`, `ScriptStringOut`, `ScriptStringFree`) لضمان دقة قياس العرض والتفاف الأسطر والقص الآمن دون إفساد التشكيل وتطبيق خوارزمية BiDi.
- **دعم النصوص المختلطة:** معالجة سليمة للنصوص التي تجمع بين العربية والإنجليزية والأرقام وعلامات الترقيم.
- **الاعتمادات داخل المود:** قسم **حول التعريب والاعتمادات** في الإعدادات يعرض **Kindeeer** (المطور الأصلي)، و**Z9IP** (التعريب العربي والصيانة)، والإفصاح عن الذكاء الاصطناعي.
- **الحفاظ على اللغات الـ 13 الأصلية:** الإنجليزية والبولندية والألمانية والفرنسية والإيطالية والإسبانية والبرتغالية والروسية واليابانية والكورية والصينية المبسطة والصينية التقليدية والتركية تبقى كما هي دون حذف.
- **بدون ملفات إضافية:** كل ما يلزم للتعريب مدمج داخل `local_achievements.dll`؛ ويبقى ملف `local_achievements.pak` الأصلي كما هو دون تعديل.

### التثبيت

1. انتقل إلى مجلد `mods` الخاص باللعبة واحتفظ بنسخة احتياطية من ملف `local_achievements.dll` الحالي إن وُجد.
2. حمّل ملف `local_achievements.dll` من [صفحة الإصدارات (Releases)](https://github.com/Z9IP/local-achievements-ar/releases).
3. انسخ ملف `local_achievements.dll` إلى مجلد `mods` واستبدل به الملف القديم.
4. اترك ملف `local_achievements.pak` الأصلي بجانب `local_achievements.dll` كما هو — **لا يحتاج إلى تعديل أو استبدال من أجل التعريب العربي**.
5. شغّل اللعبة، افتح قائمة الإنجازات (`F7` افتراضياً، أو الزر المخصص لديك)، ثم انتقل إلى **الإعدادات ← اللغة** واختر **العربية**.

### التوافق

- **الإصدار الأساسي:** `v3.1.0`
- **المعمارية:** Windows `x86_64` (`0x8664`)
- **المشروع الأصلي:** [Kindeeer/local-achievements](https://github.com/Kindeeer/local-achievements)
- **التعريب العربي:** **Z9IP**

> **ملاحظة التحقق:** تم التحقق من اختبارات الوحدات (`cargo test --workspace --locked -- --test-threads=1`) ومعاينات الواجهة المولّدة (`tests::preview`, `tests::preview_map`, `tests::the_welcome_window_is_painted`) على كود الإصدار `v3.1.0`. لم يتم تنفيذ اختبار حقن فعلي للـ DLL داخل لعبة حية جارية في بيئة البناء، ولم يتم اختبار التوافق مع إصدارات أخرى غير `v3.1.0`.

### ادعم هذا المشروع

هل أعجبك التعريب العربي؟

دعمك يساعد **Z9IP** على مواصلة صيانة هذا المشروع وتحسينه وتطويره.

ادعم **Z9IP** عبر Ko-fi:

[![Support Z9IP on Ko-fi](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/z9ip_)

[https://ko-fi.com/z9ip_](https://ko-fi.com/z9ip_)

### الاعتمادات

- **المطور الأصلي:** [Kindeeer](https://github.com/Kindeeer) — [Kindeeer/local-achievements](https://github.com/Kindeeer/local-achievements)
- **التعريب العربي والصيانة:** **Z9IP**

راجع ملف [CREDITS.md](CREDITS.md) للاطلاع على تفاصيل الاعتمادات الكاملة.

### الإفصاح عن الذكاء الاصطناعي

تم تطوير هذا التعريب بمساعدة أدوات الذكاء الاصطناعي، بما فيها Google Antigravity وGemini، واستخدمت هذه الأدوات في الترجمة والتعريب والتعديلات البرمجية ودعم الكتابة العربية من اليمين إلى اليسار والمساعدة في الاختبارات.

### الترخيص

المشروع الأصلي مرخص تحت رخصة **GNU General Public License v3.0 or later (`GPL-3.0-or-later`)**.
تحافظ نسخة التعريب العربية المعدّلة هذه على الرخصة والشروط نفسها. راجع ملف [LICENSE](LICENSE) و[المستودع الأصلي](https://github.com/Kindeeer/local-achievements) لمزيد من التفاصيل.
