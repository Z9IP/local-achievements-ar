# Local Achievements Arabic

**Unofficial Arabic Localization by Z9IP**

An unofficial Arabic localization fork of [Local Achievements](https://github.com/Kindeeer/local-achievements) (originally developed by **Kindeeer**), built on **v3.1.0** for **Windows x86_64**.

---

## About

**Local Achievements** by [Kindeeer](https://github.com/Kindeeer) keeps GTA VI achievement progress, a 100% checklist, and an interactive map of Leonida locally on your PC (for VODKA, LarpCity, and compatible builds) with no account or network required.

**Local Achievements Arabic** adds official-style Arabic (`ar`) language support into the mod itself—including full UI localization, Arabic achievement titles/descriptions, 100% checklist, map descriptions, and proper Arabic right-to-left (RTL) text shaping—while keeping all 13 original languages and all original gameplay/save behavior intact.

---

## Features

- Full Arabic user interface (menus, settings, welcome screen, prompts, and alerts).
- Arabic achievement names and descriptions (55 achievements).
- Arabic 100% checklist (sections, steps, counters, and missable hints).
- Arabic map labels, layer names, code hints, and location descriptions.
- Right-to-left (RTL) support.
- Arabic contextual shaping.
- Mixed Arabic and English text support (including numbers and punctuation).
- Windows Uniscribe integration (`usp10.dll`: `ScriptStringAnalyse`, `ScriptString_pSize`, `ScriptStringOut`, `ScriptStringFree`) for accurate text width measurement, line wrapping, truncation, and BiDi rendering.
- All 13 original languages preserved without removal.
- Includes an in-mod **About & Credits** section in Settings displaying **Z9IP** and the AI disclosure.

---

## Installation

1. Locate your game's `mods` folder and back up your existing `local_achievements.dll` if present.
2. Download `local_achievements.dll` from the latest Release of this repository.
3. Copy `local_achievements.dll` into your `mods` folder, replacing the old DLL.
4. Keep your original `local_achievements.pak` beside `local_achievements.dll` as-is — **it does not need to be replaced or modified for Arabic localization**.
5. Launch the game, open the Achievements overlay (`F7` by default, or your configured key/pad button), go to **Settings → Language**, and select **العربية**.

---

## Compatibility

- **Base version:** `3.1.0`
- **Architecture:** Windows `x86_64` (`0x8664`)
- **Original project:** [Kindeeer/local-achievements](https://github.com/Kindeeer/local-achievements)
- **Arabic localization:** **Z9IP**

> **Note:** Compatibility has been verified against the v3.1.0 source codebase, unit tests, and generated UI previews (`tests::preview`, `tests::preview_map`, `tests::the_welcome_window_is_painted`). Live in-game DLL injection on a running game build was not executed in the build environment. Other versions beyond `3.1.0` have not been tested.

---

## Credits

- **Original developer:** [Kindeeer](https://github.com/Kindeeer) ([Kindeeer/local-achievements](https://github.com/Kindeeer/local-achievements))
- **Arabic localization and maintenance:** **Z9IP**

See [CREDITS.md](CREDITS.md) for full attribution details.

---

## Support This Project

Enjoying the Arabic localization?

Your support helps **Z9IP** continue maintaining, improving, and expanding this project.

Support **Z9IP** on Ko-fi:

[![Support Z9IP on Ko-fi](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/z9ip_)

🔗 [https://ko-fi.com/z9ip_](https://ko-fi.com/z9ip_)

---

## AI Disclosure

This Arabic localization was developed with assistance from AI tools, including Google Antigravity and Gemini. AI assistance was used for translation, localization, code modifications, Arabic RTL support, and testing assistance.

---

## License

The original project is licensed under the **GNU General Public License v3.0 or later (`GPL-3.0-or-later`)**.
This modified Arabic localization fork preserves the same license and terms. See [LICENSE](LICENSE) and the [original repository](https://github.com/Kindeeer/local-achievements) for details.

---

## العربية — نبذة عن التعريب

**Local Achievements Arabic** هو تعريب عربي غير رسمي لمود **Local Achievements** (من تطوير **Kindeeer**)، مبني على الإصدار **3.1.0** لنظام Windows `x86_64`، من إعداد وصيانة **Z9IP**.

### المزايا
- تعريب كامل لواجهة المستخدم والقوائم والإعدادات وشاشة الترحيب والتنبيهات.
- تعريب أسماء الإنجازات وأوصافها (55 إنجازاً) وقائمة 100% بالكامل.
- تعريب أسماء طبقات الخريطة وأوصاف المواقع وتلميحات الرموز.
- دعم حقيقي للكتابة العربية المتصلة واتجاه اليمين إلى اليسار (RTL) والنصوص المختلطة العربية والإنجليزية والأرقام عبر **Windows Uniscribe**.
- الحفاظ على جميع اللغات الـ 13 الأصلية دون حذف، وعدم الحاجة لتعديل أو استبدال ملف `local_achievements.pak`.

### التثبيت
1. احتفظ بنسخة احتياطية من ملف `local_achievements.dll` الأصلي داخل مجلد `mods`.
2. حمّل ملف `local_achievements.dll` من صفحة الإصدارات (Releases) واستبدل به الملف القديم.
3. اترك ملف `local_achievements.pak` الأصلي بجانب الـ DLL كما هو دون تعديل.
4. من داخل المود افتح **الإعدادات ← اللغة** واختر **العربية**.

### الإفصاح عن الذكاء الاصطناعي
تم تطوير هذا التعريب بمساعدة أدوات الذكاء الاصطناعي، بما فيها Google Antigravity وGemini، واستخدمت هذه الأدوات في الترجمة والتعريب والتعديلات البرمجية ودعم الكتابة العربية من اليمين إلى اليسار والمساعدة في الاختبارات.
