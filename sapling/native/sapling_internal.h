#ifndef SAPLING_NATIVE_SAPLING_INTERNAL_H_
#define SAPLING_NATIVE_SAPLING_INTERNAL_H_

#include <stdbool.h>
#include <stdint.h>

#import "sapling_bridge.h"

#ifdef __OBJC__
#import <AppKit/AppKit.h>

@interface SaplingTarget : NSObject
@property(nonatomic, assign) uint64_t handler;
@property(nonatomic, copy) NSString *payload;
- (instancetype)initWithHandler:(uint64_t)handler;
- (void)fire:(id)sender;
- (void)fireSwitch:(NSSwitch *)sender;
- (void)firePopup:(NSPopUpButton *)sender;
- (void)fireSegmented:(NSSegmentedControl *)sender;
- (void)fireTimer:(NSTimer *)timer;
@end

int64_t SPLPutHandle(id obj);
id SPLGetHandle(int64_t handle);
void SPLDropHandle(int64_t handle);

NSString *SPLStringFromUTF8(const char *cstr);
double SPLClamp(double value, double minValue, double maxValue);
NSApplicationActivationPolicy SPLDefaultActivationPolicy(void);
void SPLPanelSetDismissSuppressed(bool suppressed);
void SPLViewResetInteractiveDescendants(NSView *root);
void SPLResetStackHover(NSView *view);
BOOL SPLHandlePerformKeyEquivalent(NSView *view, NSEvent *event);
BOOL SPLDispatchSubtreeKeyEquivalent(NSView *view, NSEvent *event);
void SPLSetViewInteractiveSurface(NSView *view, BOOL interactive);
BOOL SPLIsViewInteractiveSurface(NSView *view);
NSInteger SPLViewPanelEntranceOrder(NSView *view);
BOOL SPLViewInActivelyScrollingList(NSView *view);
BOOL SPLViewParentHandlesReorder(NSView *view);
void SPLDispatchRowClick(NSArray<NSView *> *rows, NSInteger index, NSEvent *event);
BOOL SPLHitVisibleSurface(NSView *view, NSPoint windowPoint, BOOL *foundAny);
void SPLAnimatePanelEntranceViews(NSView *hostedView, CALayer *hostLayer);

BOOL SPLWindowTryPark(id obj);
void SPLWindowFlushRecycled(void);
NSDictionary *SPLWindowExportShellMeta(void);
void SPLWindowImportShellMeta(NSDictionary *meta);
BOOL SPLPanelTryPark(id obj);
void SPLPanelFlushRecycled(void);
BOOL SPLStatusItemTryPark(id obj);
void SPLStatusItemFlushRecycled(void);
#endif

void SPLAppInit(int32_t activationPolicy);
void SPLAppInstallStandardMenu(const char *titlesNl);
uint64_t SPLNextEvent(void);
const char *SPLEventPayload(void);
void SPLQuit(void);
void SPLRelease(int64_t handle);
void SPLWakeEventLoop(void);
bool SPLShouldQuit(void);
void SPLClearStaleEvents(uint32_t activeGeneration);

int64_t SPLHandlerBase(void);
uint32_t SPLCurrentHandlerGeneration(void);
int32_t SPLHotReloadKind(void);
bool SPLHotIsReloading(void);
bool SPLHotIsRestoring(void);
char *SPLHotCopySlot(const char *key);
void SPLHotSetSlot(const char *key, const char *json);
void SPLHotClearSlots(void);
void SPLHotEnterGeneration(int32_t reloadKind);
void SPLHotFinishRestore(void);
void SPLHotScheduleDylib(const char *dylibPath);
bool SPLHotConsumePendingDylib(char **outDylibPath);
void SPLHotScheduleHostRestart(const char *stateFilePath, const char *nextDylibPath);
bool SPLHotConsumeHostRestart(char **outStateFilePath, char **outDylibPath);
bool SPLHotHasPendingTransition(void);
bool SPLHotWriteStateFile(const char *path);
bool SPLHotReadStateFile(const char *path);
void SPLHotSetTestReloadMode(int32_t reloadKind, bool reloading);

int64_t SPLTimerStart(int64_t ms, bool repeat, uint64_t handler);
void SPLTimerStop(int64_t handle);
int64_t SPLHotkeyRegister(int32_t keyCode, int32_t modifiers, uint64_t handler);

void SPLFreeString(char *str);
char *SPLDialogOpenFile(const char *title, const char *extensionsNl);
char *SPLDialogPickDirectory(const char *title, bool canCreateDirectories);
char *SPLDialogPickFiles(const char *title, const char *extensionsNl);
bool SPLDialogRevealInFinder(const char *path);
char *SPLDialogPromptText(const char *title, const char *message, const char *placeholder,
                          const char *initial, const char *confirmLabel, const char *cancelLabel);
void SPLDialogShowAlert(const char *title, const char *message, const char *buttonLabel);

int64_t SPLStatusItemCreate(void);
void SPLStatusItemSetTitle(int64_t handle, const char *title);
void SPLStatusItemSetSymbol(int64_t handle, const char *symbolName, const char *accessibilityLabel);
void SPLStatusItemSetCustomView(int64_t statusHandle, int64_t viewHandle, double fixedWidth);
void SPLStatusItemSetMenu(int64_t handle, int64_t menuHandle);

int64_t SPLMenuCreate(void);
void SPLMenuSetItems(int64_t menuHandle, const int64_t *itemHandles, int64_t count);
int64_t SPLMenuItemCreate(const char *title, const char *keyEquiv, int32_t modifiers,
                          uint64_t handler);
void SPLMenuItemSetTitle(int64_t handle, const char *title);
void SPLMenuItemSetEnabled(int64_t handle, bool enabled);
void SPLMenuItemSetState(int64_t handle, int32_t state);
void SPLMenuItemSetSubmenu(int64_t handle, int64_t submenuHandle);
int64_t SPLMenuHeaderCreate(const char *title);
int64_t SPLMenuSeparatorCreate(void);

int64_t SPLPanelCreate(double width, double topAnchorRatio, uint64_t dismissHandler);
void SPLPanelSetContent(int64_t panelHandle, int64_t viewHandle);
void SPLPanelShow(int64_t panelHandle, bool animated);
void SPLPanelHide(int64_t panelHandle);
void SPLPanelResizeHeight(int64_t panelHandle, double height, bool animated);
bool SPLPanelIsVisible(int64_t panelHandle);

int64_t SPLWindowCreate(const char *title, double width, double height, bool resizable,
                        uint64_t closeHandler);
void SPLWindowSetContent(int64_t winHandle, int64_t viewHandle);
void SPLWindowSetTitle(int64_t winHandle, const char *title);
int64_t SPLWindowCreateSettings(const char *title, double width, double height);
void SPLWindowAddTab(int64_t winHandle, const char *title, const char *symbolName,
                     int64_t viewHandle);
void SPLSettingsWindowSetTabTitle(int64_t winHandle, int32_t tabIndex, const char *title);
void SPLWindowShow(int64_t winHandle);
void SPLWindowHide(int64_t winHandle);

int64_t SPLStackCreate(int32_t axis, double spacing, int32_t alignment, double padTop,
                       double padRight, double padBottom, double padLeft);
void SPLStackSetChildren(int64_t stackHandle, const int64_t *childHandles, int64_t count);
void SPLStackOnReorder(int64_t stackHandle, uint64_t handler);
void SPLStackEnableFluidHover(int64_t stackHandle, double cornerRadius);
void SPLStackSetPillStrip(int64_t stackHandle, int32_t selectedIndex, double cornerRadius);

int64_t SPLTextCreate(const char *text, int32_t fontStyle, double sizePt, int32_t colorRole,
                      int32_t maxLines);
void SPLTextSetString(int64_t handle, const char *text);
void SPLTextSetFont(int64_t handle, int32_t fontStyle, double sizePt);
void SPLTextSetColor(int64_t handle, int32_t colorRole);
void SPLTextSetLines(int64_t handle, int32_t maxLines);

int64_t SPLImageCreate(double sizePt, double cornerRadius, const char *placeholderSymbol);
void SPLImageSetUrl(int64_t handle, const char *url);
void SPLImageSetSymbol(int64_t handle, const char *symbolName);
void SPLImageSetCorner(int64_t handle, double cornerRadius);

int64_t SPLButtonCreate(const char *title, const char *symbol, int32_t style, uint64_t handler);
void SPLButtonSetTitle(int64_t handle, const char *title);
void SPLButtonSetSymbol(int64_t handle, const char *symbol);
void SPLButtonSetEnabled(int64_t handle, bool enabled);

int64_t SPLShortcutRecorderCreate(const char *prompt, uint64_t handler);
void SPLShortcutRecorderSetDisplay(int64_t handle, const char *text);
void SPLShortcutRecorderSetPrompt(int64_t handle, const char *prompt);

int64_t SPLSearchFieldCreate(const char *placeholder, double fontSize, uint64_t changeHandler,
                             uint64_t commandHandler);
void SPLSearchFieldSetText(int64_t handle, const char *text);
void SPLSearchFieldSetPlaceholder(int64_t handle, const char *placeholder);

int64_t SPLTextFieldCreate(const char *placeholder, const char *initial, uint64_t changeHandler,
                           uint64_t commitHandler);
void SPLTextFieldSetText(int64_t handle, const char *text);
void SPLTextFieldSetPlaceholder(int64_t handle, const char *placeholder);

int64_t SPLToggleCreate(bool initial, uint64_t handler);
void SPLToggleSetState(int64_t handle, bool on);

int64_t SPLPopupCreate(uint64_t handler);
void SPLPopupSetItems(int64_t handle, const char *itemsNl, int32_t selectedIndex);
void SPLPopupSetSelected(int64_t handle, int32_t index);

int64_t SPLSegmentedCreate(uint64_t handler);
void SPLSegmentedSetItems(int64_t handle, const char *itemsNl, int32_t selectedIndex);
void SPLSegmentedSetSelected(int64_t handle, int32_t index);

int64_t SPLScrollCreate(int64_t documentHandle, double maxHeight);
int64_t SPLHScrollCreate(int64_t documentHandle, double height);
void SPLScrollSetHeight(int64_t scrollHandle, double height);
void SPLScrollReveal(int64_t scrollHandle, int64_t targetHandle);
void SPLScrollOnBottom(int64_t scrollHandle, uint64_t handler);
void SPLScrollOnViewport(int64_t scrollHandle, uint64_t handler);
double SPLScrollConsumeViewportY(int64_t scrollHandle);
double SPLScrollViewportHeight(int64_t scrollHandle);
void SPLScrollSetOffset(int64_t scrollHandle, double offsetY);
void SPLScrollRevealRange(int64_t scrollHandle, double topY, double height);

int64_t SPLVListCreate(double hoverRadius, uint64_t hoverHandler);
void SPLVListSync(int64_t vlistHandle, double totalHeight, double rowHeight, int32_t startIndex,
                  const int64_t *slotHandles, int64_t count);

int64_t SPLGlassCreate(double cornerRadius, int64_t contentHandle);
int64_t SPLSurfaceCreate(int64_t contentHandle, double cornerRadius);
int64_t SPLCollapseCreate(int64_t contentHandle);
void SPLCollapseSetState(int64_t handle, bool expanded, double targetHeight);
int64_t SPLFadeCreate(int64_t contentHandle);
void SPLFadeSetVisible(int64_t handle, bool visible);
int64_t SPLTransitionBoxCreate(int64_t contentHandle);
void SPLTransitionBoxPrepare(int64_t handle, int32_t direction);
void SPLTransitionBoxCommit(int64_t handle);

int64_t SPLGlassOrbCreate(const char *symbol, double sizePt, uint64_t handler);
void SPLGlassOrbSetSymbol(int64_t handle, const char *symbol);
void SPLGlassOrbSetActive(int64_t handle, bool active);
int64_t SPLGlassButtonCreate(const char *symbol, double sizePt, bool prominent, double glyphOffsetX,
                             uint64_t handler);
void SPLGlassButtonSetSymbol(int64_t handle, const char *symbol);
void SPLGlassButtonSetTint(int64_t handle, int32_t colorRole);
void SPLGlassButtonSetGlyphOffset(int64_t handle, double offsetX);
int64_t SPLGlassPillCreate(const char *title, uint64_t handler);
void SPLGlassPillSetTitle(int64_t handle, const char *title);
void SPLGlassPillSetActive(int64_t handle, bool active);

int64_t SPLScrubberCreate(uint64_t changeHandler);
void SPLScrubberSetProgress(int64_t handle, double fraction);
int64_t SPLSpacerCreate(void);
int64_t SPLDividerCreate(void);
int64_t SPLProgressCreate(void);
void SPLProgressSet(int64_t handle, double fraction);

void SPLViewSetHidden(int64_t handle, bool hidden);
void SPLViewSetRevealed(int64_t handle, bool visible, int32_t style);
void SPLViewSetSize(int64_t handle, double width, double height);
void SPLViewSetTooltip(int64_t handle, const char *tooltip);
void SPLViewSetHighlight(int64_t handle, bool highlighted, double cornerRadius);
void SPLViewSetRowState(int64_t handle, int32_t state, double cornerRadius);
void SPLViewPopMenu(int64_t viewHandle, const char *itemsNl, int32_t checkedIndex,
                    uint64_t handler);
void SPLViewOnPress(int64_t handle, uint64_t handler);
void SPLViewOnDoubleClick(int64_t handle, uint64_t handler);
void SPLViewOnHover(int64_t handle, uint64_t handler);
void SPLViewFocus(int64_t handle);
void SPLViewSetKeyEquivalentHandler(int64_t handle, uint64_t handler, const char *keysNl);
void SPLViewSetInteractiveSurface(int64_t handle, bool interactive);
void SPLViewSetPanelEntranceOrder(int64_t handle, int32_t order);

#endif  // SAPLING_NATIVE_SAPLING_INTERNAL_H_
