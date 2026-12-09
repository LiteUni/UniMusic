#import "sapling_internal.h"

#import <objc/runtime.h>

static const void *const kKeyEquivHandlerKey = (const void *)&kKeyEquivHandlerKey;
static const void *const kKeyEquivKeysKey = (const void *)&kKeyEquivKeysKey;
static const void *const kInteractiveSurfaceKey = (const void *)&kInteractiveSurfaceKey;
static const void *const kPanelEntranceOrderKey = (const void *)&kPanelEntranceOrderKey;

void SPLSetViewInteractiveSurface(NSView *view, BOOL interactive) {
  if (view == nil) {
    return;
  }
  objc_setAssociatedObject(view, kInteractiveSurfaceKey, interactive ? @YES : nil,
                           OBJC_ASSOCIATION_RETAIN_NONATOMIC);
}

BOOL SPLIsViewInteractiveSurface(NSView *view) {
  if (view == nil) {
    return NO;
  }
  return [objc_getAssociatedObject(view, kInteractiveSurfaceKey) boolValue];
}

void SPLViewSetInteractiveSurface(int64_t handle, bool interactive) {
  SPLSetViewInteractiveSurface(SPLResolveView(handle), interactive ? YES : NO);
}

void SPLViewSetPanelEntranceOrder(int64_t handle, int32_t order) {
  NSView *view = SPLResolveView(handle);
  if (view == nil) {
    return;
  }
  objc_setAssociatedObject(view, kPanelEntranceOrderKey, order >= 0 ? @(order) : nil,
                           OBJC_ASSOCIATION_RETAIN_NONATOMIC);
}

NSInteger SPLViewPanelEntranceOrder(NSView *view) {
  if (view == nil) {
    return -1;
  }
  NSNumber *num = objc_getAssociatedObject(view, kPanelEntranceOrderKey);
  return num != nil ? num.integerValue : -1;
}

static BOOL MenuHasMatchingItem(NSMenu *menu, NSString *chars, NSEventModifierFlags eventMods) {
  if (menu == nil) {
    return NO;
  }
  NSEventModifierFlags relevantMask = NSEventModifierFlagCommand | NSEventModifierFlagOption |
                                      NSEventModifierFlagControl | NSEventModifierFlagShift;
  NSEventModifierFlags normalizedMods = eventMods & relevantMask;
  for (NSMenuItem *item in menu.itemArray) {
    if (item.hasSubmenu && MenuHasMatchingItem(item.submenu, chars, eventMods)) {
      return YES;
    }
    if (!item.enabled || item.keyEquivalent.length == 0) {
      continue;
    }
    if ([[item.keyEquivalent lowercaseString] isEqualToString:chars]) {
      NSEventModifierFlags itemMods = item.keyEquivalentModifierMask & relevantMask;
      if (itemMods == normalizedMods) {
        return YES;
      }
    }
  }
  return NO;
}

void SPLViewSetKeyEquivalentHandler(int64_t handle, uint64_t handler, const char *keysNl) {
  NSView *view = SPLResolveView(handle);
  if (view == nil) {
    return;
  }
  objc_setAssociatedObject(view, kKeyEquivHandlerKey, handler != 0 ? @(handler) : nil,
                           OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  NSString *raw = SPLStringFromUTF8(keysNl);
  if (raw.length > 0) {
    NSMutableSet<NSString *> *set = [[NSMutableSet alloc] init];
    for (NSString *line in [raw componentsSeparatedByString:@"\n"]) {
      if (line.length > 0) {
        [set addObject:line];
      }
    }
    objc_setAssociatedObject(view, kKeyEquivKeysKey, set.count > 0 ? set : nil,
                             OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  } else {
    objc_setAssociatedObject(view, kKeyEquivKeysKey, nil, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  }
}

BOOL SPLHandlePerformKeyEquivalent(NSView *view, NSEvent *event) {
  if (view == nil || event == nil) {
    return NO;
  }
  uint64_t handler = [objc_getAssociatedObject(view, kKeyEquivHandlerKey) unsignedLongLongValue];
  if (handler == 0 || !view.window.isKeyWindow || view.hiddenOrHasHiddenAncestor) {
    return NO;
  }
  NSEventModifierFlags flags = event.modifierFlags & NSEventModifierFlagDeviceIndependentFlagsMask;
  int32_t mods = 0;
  if ((flags & NSEventModifierFlagCommand) != 0) {
    mods |= 1;
  }
  if ((flags & NSEventModifierFlagOption) != 0) {
    mods |= 2;
  }
  if ((flags & NSEventModifierFlagControl) != 0) {
    mods |= 4;
  }
  if ((flags & NSEventModifierFlagShift) != 0) {
    mods |= 8;
  }
  NSString *rawChars = event.charactersIgnoringModifiers;
  if (rawChars == nil || rawChars.length == 0) {
    return NO;
  }
  NSString *chars = mods != 0 ? rawChars.lowercaseString : rawChars;
  NSString *payload = [NSString stringWithFormat:@"%@|%d", chars, mods];
  NSSet<NSString *> *allowed = objc_getAssociatedObject(view, kKeyEquivKeysKey);
  if (allowed != nil) {
    if (![allowed containsObject:payload]) {
      return NO;
    }
    SPLPostEvent(handler, payload.UTF8String);
    return YES;
  }
  if (mods == 0 || MenuHasMatchingItem(NSApp.mainMenu, chars, flags)) {
    return NO;
  }
  SPLPostEvent(handler, payload.UTF8String);
  return YES;
}

BOOL SPLDispatchSubtreeKeyEquivalent(NSView *view, NSEvent *event) {
  if (view == nil || view.hidden) {
    return NO;
  }
  for (NSView *sub in view.subviews) {
    if (SPLDispatchSubtreeKeyEquivalent(sub, event)) {
      return YES;
    }
  }
  return SPLHandlePerformKeyEquivalent(view, event);
}
