#import "sapling_internal.h"

#include <math.h>

#import <objc/runtime.h>

static const void *const kViewTargetKey = (const void *)&kViewTargetKey;

@interface SaplingShortcutRecorder : NSButton
@property(nonatomic, assign) uint64_t recordHandler;
@property(nonatomic, assign) BOOL recording;
@property(nonatomic, copy) NSString *displayTitle;
@property(nonatomic, copy) NSString *promptTitle;
@end

static NSString *ShortcutKeyLabel(NSEvent *event) {
  switch (event.keyCode) {
    case 49:
      return @"Space";
    case 36:
      return @"↩";
    case 48:
      return @"⇥";
    case 51:
      return @"⌫";
    case 117:
      return @"⌦";
    case 123:
      return @"←";
    case 124:
      return @"→";
    case 125:
      return @"↓";
    case 126:
      return @"↑";
    case 122:
      return @"F1";
    case 120:
      return @"F2";
    case 99:
      return @"F3";
    case 118:
      return @"F4";
    case 96:
      return @"F5";
    case 97:
      return @"F6";
    case 98:
      return @"F7";
    case 100:
      return @"F8";
    case 101:
      return @"F9";
    case 109:
      return @"F10";
    case 103:
      return @"F11";
    case 111:
      return @"F12";
    default: {
      NSString *chars = [event charactersByApplyingModifiers:0];
      return chars.length > 0 ? chars.uppercaseString : @"";
    }
  }
}

@implementation SaplingShortcutRecorder
- (BOOL)acceptsFirstResponder {
  return self.recording;
}

- (void)startRecording:(id)sender {
  (void)sender;
  self.recording = YES;
  self.focusRingType = NSFocusRingTypeDefault;
  self.title = self.promptTitle != nil ? self.promptTitle : @"";
  [self.window makeFirstResponder:self];
}

- (void)stopRecording {
  self.recording = NO;
  self.focusRingType = NSFocusRingTypeNone;
  self.title = self.displayTitle != nil ? self.displayTitle : @"";
}

- (BOOL)resignFirstResponder {
  if (self.recording) {
    [self stopRecording];
  }
  return [super resignFirstResponder];
}

- (void)handleShortcut:(NSEvent *)event {
  NSEventModifierFlags flags = event.modifierFlags & NSEventModifierFlagDeviceIndependentFlagsMask;
  BOOL hasCmd = (flags & NSEventModifierFlagCommand) != 0;
  BOOL hasOpt = (flags & NSEventModifierFlagOption) != 0;
  BOOL hasCtrl = (flags & NSEventModifierFlagControl) != 0;
  BOOL hasShift = (flags & NSEventModifierFlagShift) != 0;

  if (event.keyCode == 53 && !hasCmd && !hasOpt && !hasCtrl) {
    [self stopRecording];
    return;
  }
  if (!hasCmd && !hasOpt && !hasCtrl) {
    NSBeep();
    return;
  }

  NSString *label = ShortcutKeyLabel(event);
  if (label.length == 0) {
    NSBeep();
    return;
  }

  int32_t mods = (hasCmd ? 1 : 0) | (hasOpt ? 2 : 0) | (hasCtrl ? 4 : 0) | (hasShift ? 8 : 0);
  NSString *payload =
      [NSString stringWithFormat:@"%u\t%d\t%@", (unsigned)event.keyCode, mods, label];
  SPLPostEvent(self.recordHandler, payload.UTF8String);
  [self stopRecording];
}

- (void)keyDown:(NSEvent *)event {
  if (self.recording) {
    [self handleShortcut:event];
  } else {
    [super keyDown:event];
  }
}

- (BOOL)performKeyEquivalent:(NSEvent *)event {
  if (self.recording && self.window.firstResponder == self) {
    [self handleShortcut:event];
    return YES;
  }
  return [super performKeyEquivalent:event];
}
@end

static NSImage *ButtonSymbolImage(NSString *symbolName, NSString *desc) {
  if (symbolName.length == 0) {
    return nil;
  }
  NSImageSymbolConfiguration *cfg =
      [NSImageSymbolConfiguration configurationWithPointSize:13.0 weight:NSFontWeightMedium];
  NSImage *base = [NSImage imageWithSystemSymbolName:symbolName accessibilityDescription:desc];
  return [base imageWithSymbolConfiguration:cfg];
}

int64_t SPLButtonCreate(const char *title, const char *symbol, int32_t style, uint64_t handler) {
  NSString *str = SPLStringFromUTF8(title);
  NSString *sym = SPLStringFromUTF8(symbol);
  SaplingTarget *target = [[SaplingTarget alloc] initWithHandler:handler];
  NSButton *btn = nil;
  if (sym.length > 0 && str.length == 0) {
    NSImage *img = ButtonSymbolImage(sym, nil);
    if (img != nil) {
      btn = [NSButton buttonWithImage:img target:target action:@selector(fire:)];
    } else {
      btn = [NSButton buttonWithTitle:@"" target:target action:@selector(fire:)];
      btn.imagePosition = NSImageOnly;
    }
    btn.bezelStyle = NSBezelStyleAccessoryBarAction;
  } else {
    btn = [NSButton buttonWithTitle:str target:target action:@selector(fire:)];
    if (sym.length > 0) {
      btn.image = ButtonSymbolImage(sym, str);
      btn.imagePosition = NSImageLeading;
    }
    btn.bezelStyle = style == 1 ? NSBezelStyleAccessoryBarAction : NSBezelStylePush;
  }
  btn.controlSize = NSControlSizeRegular;
  btn.font = [NSFont systemFontOfSize:13.0];
  if (style == 2) {
    btn.bordered = NO;
  }
  btn.translatesAutoresizingMaskIntoConstraints = NO;
  SPLSetViewInteractiveSurface(btn, YES);
  objc_setAssociatedObject(btn, kViewTargetKey, target, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  return SPLPutHandle(btn);
}

void SPLButtonSetTitle(int64_t handle, const char *title) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[NSButton class]]) {
    return;
  }
  NSButton *btn = (NSButton *)obj;
  NSString *nextTitle = SPLStringFromUTF8(title);
  if (![btn.title isEqualToString:nextTitle]) {
    btn.title = nextTitle;
  }
}

void SPLButtonSetSymbol(int64_t handle, const char *symbol) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[NSButton class]]) {
    return;
  }
  NSButton *btn = (NSButton *)obj;
  btn.image = ButtonSymbolImage(SPLStringFromUTF8(symbol), btn.title);
  if (btn.image != nil && btn.title.length == 0) {
    btn.imagePosition = NSImageOnly;
  }
}

void SPLButtonSetEnabled(int64_t handle, bool enabled) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[NSButton class]]) {
    return;
  }
  NSButton *btn = (NSButton *)obj;
  BOOL wantEnabled = enabled ? YES : NO;
  if (btn.enabled != wantEnabled) {
    btn.enabled = wantEnabled;
  }
}

int64_t SPLShortcutRecorderCreate(const char *prompt, uint64_t handler) {
  SaplingShortcutRecorder *btn = [[SaplingShortcutRecorder alloc] init];
  btn.bezelStyle = NSBezelStyleAccessoryBarAction;
  btn.controlSize = NSControlSizeRegular;
  btn.font = [NSFont systemFontOfSize:13.0];
  btn.focusRingType = NSFocusRingTypeNone;
  btn.translatesAutoresizingMaskIntoConstraints = NO;
  btn.recordHandler = handler;
  btn.promptTitle = SPLStringFromUTF8(prompt);
  btn.displayTitle = @"";
  btn.target = btn;
  btn.action = @selector(startRecording:);
  SPLSetViewInteractiveSurface(btn, YES);
  return SPLPutHandle(btn);
}

void SPLShortcutRecorderSetDisplay(int64_t handle, const char *text) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[SaplingShortcutRecorder class]]) {
    return;
  }
  SaplingShortcutRecorder *btn = (SaplingShortcutRecorder *)obj;
  NSString *title = SPLStringFromUTF8(text);
  btn.displayTitle = title;
  if (!btn.recording) {
    btn.title = title;
  }
}

void SPLShortcutRecorderSetPrompt(int64_t handle, const char *prompt) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[SaplingShortcutRecorder class]]) {
    return;
  }
  SaplingShortcutRecorder *rec = (SaplingShortcutRecorder *)obj;
  rec.promptTitle = SPLStringFromUTF8(prompt);
  if (rec.recording) {
    rec.title = rec.promptTitle;
  }
}

void SPLTextFieldSetPlaceholder(int64_t handle, const char *placeholder) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[NSTextField class]]) {
    return;
  }
  NSTextField *field = (NSTextField *)obj;
  NSString *val = SPLStringFromUTF8(placeholder);
  NSString *cur = field.placeholderString != nil ? field.placeholderString : @"";
  if (![cur isEqualToString:val]) {
    field.placeholderString = val;
  }
}

int64_t SPLToggleCreate(bool initial, uint64_t handler) {
  NSSwitch *sw = [[NSSwitch alloc] init];
  sw.translatesAutoresizingMaskIntoConstraints = NO;
  sw.controlSize = NSControlSizeRegular;
  sw.state = initial ? NSControlStateValueOn : NSControlStateValueOff;
  SaplingTarget *target = [[SaplingTarget alloc] initWithHandler:handler];
  sw.target = target;
  sw.action = @selector(fireSwitch:);
  SPLSetViewInteractiveSurface(sw, YES);
  objc_setAssociatedObject(sw, kViewTargetKey, target, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  return SPLPutHandle(sw);
}

void SPLToggleSetState(int64_t handle, bool on) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[NSSwitch class]]) {
    return;
  }
  NSSwitch *sw = (NSSwitch *)obj;
  NSControlStateValue wantState = on ? NSControlStateValueOn : NSControlStateValueOff;
  if (sw.state != wantState) {
    sw.state = wantState;
  }
}

int64_t SPLPopupCreate(uint64_t handler) {
  NSPopUpButton *btn = [[NSPopUpButton alloc] initWithFrame:NSZeroRect pullsDown:NO];
  btn.translatesAutoresizingMaskIntoConstraints = NO;
  btn.controlSize = NSControlSizeRegular;
  btn.font = [NSFont systemFontOfSize:13.0];
  SaplingTarget *target = [[SaplingTarget alloc] initWithHandler:handler];
  btn.target = target;
  btn.action = @selector(firePopup:);
  SPLSetViewInteractiveSurface(btn, YES);
  objc_setAssociatedObject(btn, kViewTargetKey, target, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  return SPLPutHandle(btn);
}

void SPLPopupSetItems(int64_t handle, const char *itemsNl, int32_t selectedIndex) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[NSPopUpButton class]]) {
    return;
  }
  NSPopUpButton *btn = (NSPopUpButton *)obj;
  [btn removeAllItems];
  NSString *raw = SPLStringFromUTF8(itemsNl);
  if (raw.length > 0) {
    NSArray<NSString *> *parts = [raw componentsSeparatedByString:@"\n"];
    [btn addItemsWithTitles:parts];
    if (selectedIndex >= 0 && selectedIndex < (int32_t)parts.count) {
      [btn selectItemAtIndex:selectedIndex];
    }
  }
}

void SPLPopupSetSelected(int64_t handle, int32_t index) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[NSPopUpButton class]]) {
    return;
  }
  NSPopUpButton *btn = (NSPopUpButton *)obj;
  if (index >= 0 && index < (int32_t)btn.numberOfItems &&
      btn.indexOfSelectedItem != (NSInteger)index) {
    [btn selectItemAtIndex:index];
  }
}

int64_t SPLSegmentedCreate(uint64_t handler) {
  NSSegmentedControl *seg = [[NSSegmentedControl alloc] init];
  seg.translatesAutoresizingMaskIntoConstraints = NO;
  seg.controlSize = NSControlSizeRegular;
  seg.font = [NSFont systemFontOfSize:13.0];
  seg.trackingMode = NSSegmentSwitchTrackingSelectOne;
  SaplingTarget *target = [[SaplingTarget alloc] initWithHandler:handler];
  seg.target = target;
  seg.action = @selector(fireSegmented:);
  SPLSetViewInteractiveSurface(seg, YES);
  objc_setAssociatedObject(seg, kViewTargetKey, target, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  return SPLPutHandle(seg);
}

void SPLSegmentedSetItems(int64_t handle, const char *itemsNl, int32_t selectedIndex) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[NSSegmentedControl class]]) {
    return;
  }
  NSSegmentedControl *seg = (NSSegmentedControl *)obj;
  NSString *raw = SPLStringFromUTF8(itemsNl);
  NSArray<NSString *> *parts = raw.length > 0 ? [raw componentsSeparatedByString:@"\n"] : @[];
  seg.segmentCount = (NSInteger)parts.count;
  for (NSUInteger i = 0; i < parts.count; i++) {
    [seg setLabel:parts[i] forSegment:(NSInteger)i];
  }
  if (selectedIndex >= 0 && selectedIndex < (int32_t)parts.count) {
    seg.selectedSegment = selectedIndex;
  }
}

void SPLSegmentedSetSelected(int64_t handle, int32_t index) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[NSSegmentedControl class]]) {
    return;
  }
  NSSegmentedControl *seg = (NSSegmentedControl *)obj;
  if (index >= 0 && index < seg.segmentCount && seg.selectedSegment != (NSInteger)index) {
    seg.selectedSegment = index;
  }
}

int64_t SPLSpacerCreate(void) {
  NSView *spacer = [[NSView alloc] init];
  spacer.translatesAutoresizingMaskIntoConstraints = NO;
  [spacer setContentHuggingPriority:1 forOrientation:NSLayoutConstraintOrientationHorizontal];
  [spacer setContentHuggingPriority:1 forOrientation:NSLayoutConstraintOrientationVertical];
  return SPLPutHandle(spacer);
}

int64_t SPLDividerCreate(void) {
  NSBox *line = [[NSBox alloc] init];
  line.translatesAutoresizingMaskIntoConstraints = NO;
  line.boxType = NSBoxSeparator;
  return SPLPutHandle(line);
}

int64_t SPLProgressCreate(void) {
  NSProgressIndicator *bar = [[NSProgressIndicator alloc] init];
  bar.translatesAutoresizingMaskIntoConstraints = NO;
  bar.indeterminate = NO;
  bar.minValue = 0.0;
  bar.maxValue = 1.0;
  bar.doubleValue = 0.0;
  bar.controlSize = NSControlSizeSmall;
  return SPLPutHandle(bar);
}

void SPLProgressSet(int64_t handle, double fraction) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[NSProgressIndicator class]]) {
    return;
  }
  NSProgressIndicator *bar = (NSProgressIndicator *)obj;
  double clamped = SPLClamp(fraction, 0.0, 1.0);
  if (fabs(bar.doubleValue - clamped) > 1e-6) {
    bar.doubleValue = clamped;
  }
}
