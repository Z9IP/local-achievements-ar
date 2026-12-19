# Local Achievements Arabic

**Unofficial Arabic Localization by Z9IP**

![Local Achievements](assets/banner.png)

[English](#english) · [العربية](#العربية) · [Download Latest Release](https://github.com/Z9IP/local-achievements-ar/releases/latest) · [Support Z9IP](https://creators.sa/z9ipxm)

---

## العربية

### نبذة عن المشروع

مشروع **Local Achievements** من تطوير **[Kindeeer](https://github.com/Kindeeer)** ([المستودع الأصلي](https://github.com/Kindeeer/local-achievements)). يتيح تتبع تقدم إنجازات GTA VI، وقائمة إكمال اللعبة بنسبة 100%، واستكشاف خريطة ليونيدا التفاعلية، مع حفظ البيانات محلياً على جهازك دون الحاجة إلى إنشاء حساب أو الاتصال بالشبكة.

**Local Achievements Arabic** هو مشروع تعريب عربي مستقل وغير رسمي مبني على الإصدار **v3.1.0**، لمعمارية **Windows x86_64**، من إعداد وصيانة **Z9IP**.

يضيف المشروع اللغة العربية (`ar`) مباشرة داخل ملف `local_achievements.dll`، مع الاحتفاظ باللغات الأصلية الـ13 ووظائف المود الأساسية.

### المميزات

- **واجهة عربية متكاملة:** القوائم والإعدادات وشاشة الترحيب وتلميحات الأزرار ورسائل التأكيد والتنبيهات.
- **الإنجازات بالعربية:** تعريب أسماء وأوصاف الإنجازات الـ55 المدمجة.
- **قائمة إكمال 100%:** تعريب الأقسام والأنشطة والعدادات وحالات التقدم والتنبيهات المتعلقة بالمهام القابلة للفوات.
- **الخريطة بالعربية:** تعريب طبقات الخريطة وفئات المركبات والحيوانات وتلميحات رموز الخزائن والأبواب وأوصاف المواقع، مع الإبقاء على الأسماء الرسمية عند الحاجة.
- **دعم RTL وتشكيل الحروف العربية:** استخدام Windows Uniscribe (`usp10.dll`) لمعالجة النصوص العربية واتجاه الكتابة الثنائية (BiDi)، مع قياس دقيق للنصوص والتفاف الأسطر والقص الآمن.
- **دعم النصوص المختلطة:** عرض صحيح للنصوص التي تجمع العربية والإنجليزية والأرقام وعلامات الترقيم.
- **الاعتمادات داخل المود:** قسم «حول التعريب والاعتمادات» في الإعدادات، ويعرض المطور الأصلي Kindeeer وصاحب التعريب والصيانة Z9IP، بالإضافة إلى الإفصاح عن استخدام الذكاء الاصطناعي.
- **الحفاظ على اللغات الأصلية:** تبقى اللغات الـ13 الأصلية متاحة دون حذف، وتضاف العربية لتصبح اللغة الرابعة عشرة.
- **لا حاجة إلى ملفات تعريب إضافية:** جميع بيانات التعريب مدمجة داخل `local_achievements.dll`، ويمكن استخدام ملف `local_achievements.pak` الأصلي دون تعديل.

### التثبيت

1. انتقل إلى مجلد `mods` الخاص باللعبة واحتفظ بنسخة احتياطية من ملف `local_achievements.dll` الحالي إن وجد.
2. حمّل ملف `local_achievements.dll` من [صفحة الإصدارات](https://github.com/Z9IP/local-achievements-ar/releases).
3. انسخ الملف إلى مجلد `mods` واستبدل به ملف DLL القديم.
4. اترك ملف `local_achievements.pak` الأصلي بجانب DLL كما هو؛ لا يحتاج إلى تعديل أو استبدال من أجل التعريب.
5. شغّل اللعبة وافتح واجهة الإنجازات (`F7` افتراضياً، أو مفتاحك المخصص)، ثم انتقل إلى **الإعدادات ← اللغة** واختر **العربية**.

### التوافق

- **الإصدار الأساسي:** `v3.1.0`
- **المعمارية:** Windows `x86_64` (`0x8664`)
- **المشروع الأصلي:** [Kindeeer/local-achievements](https://github.com/Kindeeer/local-achievements)
- **صاحب التعريب والصيانة:** Z9IP

تم اختبار النسخة العربية عملياً داخل اللعبة، بما في ذلك الواجهة والإنجازات والقائمة والخريطة والنصوص المختلطة ووظائف المود.

### ادعم المشروع

إذا وجدت هذا التعريب مفيداً، يمكنك دعم **Z9IP** والمساهمة في استمرار صيانته وتطويره عبر صفحته على منصة Creators.

**[ادعم Z9IP عبر Creators](https://creators.sa/z9ipxm)**

### الاعتمادات

- **المطور الأصلي:** [Kindeeer](https://github.com/Kindeeer) — [المشروع الأصلي](https://github.com/Kindeeer/local-achievements).
- **صاحب التعريب العربي والصيانة:** **Z9IP**.
- **المساعدة بالذكاء الاصطناعي:** Google Antigravity وGemini.

للمزيد من التفاصيل، راجع ملف [CREDITS.md](CREDITS.md).

### الإفصاح عن الذكاء الاصطناعي

تم تطوير هذا التعريب بمساعدة أدوات الذكاء الاصطناعي، بما فيها **Google Antigravity وGemini**. استُخدمت هذه الأدوات للمساعدة في الترجمة والتعريب والتعديلات البرمجية ودعم الكتابة العربية من اليمين إلى اليسار والمساعدة في الاختبارات.

### الترخيص

المشروع الأصلي مرخّص بموجب **GNU General Public License v3.0 or later (`GPL-3.0-or-later`)**.

يحتفظ هذا المشروع بالتعديلات والترخيص وإشعارات حقوق الملكية وفق شروط الرخصة الأصلية. راجع ملف [LICENSE](LICENSE) و[المستودع الأصلي](https://github.com/Kindeeer/local-achievements) للمزيد من التفاصيل.

---

## English

### About

**Local Achievements** was originally developed by **[Kindeeer](https://github.com/Kindeeer)** ([original repository](https://github.com/Kindeeer/local-achievements)). It tracks GTA VI achievement progress, provides a 100% completion checklist, and includes an interactive map of Leonida, while keeping its data locally on your PC without requiring an account or network connection.

**Local Achievements Arabic** is an independent, unofficial Arabic localization project based on **v3.1.0**, built for **Windows x86_64**, and maintained by **Z9IP**.

It adds Arabic (`ar`) directly to `local_achievements.dll`, while preserving the 13 original languages and the mod's core functionality.

### Features

- **Full Arabic User Interface:** Menus, settings, welcome screen, button prompts, confirmations, and alerts.
- **Arabic Achievements:** Arabic names and descriptions for all 55 built-in achievements.
- **Arabic 100% Checklist:** Localized sections, activities, counters, progress statuses, and missable-task hints.
- **Arabic Map Support:** Localized map layers, vehicle and animal categories, safe and door code hints, and location descriptions, while retaining official names where appropriate.
- **RTL and Arabic Contextual Shaping:** Windows Uniscribe (`usp10.dll`) handles Arabic shaping and bidirectional text (BiDi), with accurate text measurement, line wrapping, and safe truncation.
- **Mixed Text Support:** Proper rendering of text combining Arabic, English, numbers, and punctuation.
- **In-Mod Credits:** An About & Credits section in Settings identifies Kindeeer as the original developer and Z9IP as the Arabic localization maintainer, alongside the AI disclosure.
- **All Original Languages Preserved:** The 13 original languages remain available, with Arabic added as the 14th language.
- **No Extra Localization Files:** All Arabic localization data is embedded in `local_achievements.dll`. The original `local_achievements.pak` can be used without modification.

### Installation

1. Locate your game's `mods` folder and back up your existing `local_achievements.dll`, if present.
2. Download `local_achievements.dll` from the [Releases page](https://github.com/Z9IP/local-achievements-ar/releases).
3. Copy the DLL into your `mods` folder, replacing the existing file.
4. Keep the original `local_achievements.pak` beside the DLL as-is. It does not need to be modified or replaced for Arabic localization.
5. Launch the game, open the Achievements overlay (`F7` by default, or your configured key), navigate to **Settings → Language**, and select **العربية**.

### Compatibility

- **Base Version:** `v3.1.0`
- **Architecture:** Windows `x86_64` (`0x8664`)
- **Original Project:** [Kindeeer/local-achievements](https://github.com/Kindeeer/local-achievements)
- **Arabic Localization & Maintenance:** Z9IP

The Arabic build has been tested in-game, including the interface, achievements, checklist, map, mixed-language text, and core mod functionality.

### Support the Project

If you find this localization useful, you can support **Z9IP** and help with its continued maintenance and development through the Creators platform.

**[Support Z9IP on Creators](https://creators.sa/z9ipxm)**

### Credits

- **Original Developer:** [Kindeeer](https://github.com/Kindeeer) — [Original Project](https://github.com/Kindeeer/local-achievements).
- **Arabic Localization & Maintenance:** **Z9IP**.
- **AI Assistance:** Google Antigravity and Gemini.

See [CREDITS.md](CREDITS.md) for full attribution details.

### AI Disclosure

This Arabic localization was developed with assistance from AI tools, including **Google Antigravity and Gemini**. These tools assisted with translation, localization, code modifications, Arabic right-to-left support, and testing.

### License

The original project is licensed under the **GNU General Public License v3.0 or later (`GPL-3.0-or-later`)**.

This project preserves the applicable original license and copyright notices under the terms of that license. See [LICENSE](LICENSE) and the [original repository](https://github.com/Kindeeer/local-achievements) for details.
