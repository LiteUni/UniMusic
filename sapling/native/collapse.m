#import "motion.h"
#import "sapling_internal.h"

#include <math.h>

#import <objc/runtime.h>

@interface SaplingCollapseView : NSView
@property(nonatomic, strong) NSView *contentView;
@property(nonatomic, strong) NSLayoutConstraint *heightConstraint;
@property(nonatomic, strong) NSLayoutConstraint *bottomConstraint;
@property(nonatomic, assign) BOOL logicalExpanded;
@property(nonatomic, assign) BOOL hasInitialized;
@property(nonatomic, assign) uint64_t animToken;
@end

@implementation SaplingCollapseView
- (BOOL)isFlipped {
  return YES;
}
@end

int64_t SPLCollapseCreate(int64_t contentHandle) {
  NSView *content = SPLResolveView(contentHandle);
  if (content == nil) {
    return 0;
  }
  SaplingCollapseView *box = [[SaplingCollapseView alloc] init];
  box.translatesAutoresizingMaskIntoConstraints = NO;
  box.wantsLayer = YES;
  box.layer.masksToBounds = YES;

  content.translatesAutoresizingMaskIntoConstraints = NO;
  content.wantsLayer = YES;
  [box addSubview:content];
  [NSLayoutConstraint activateConstraints:@[
    [content.topAnchor constraintEqualToAnchor:box.topAnchor],
    [content.leadingAnchor constraintEqualToAnchor:box.leadingAnchor],
    [content.trailingAnchor constraintEqualToAnchor:box.trailingAnchor],
  ]];

  NSLayoutConstraint *hc = [box.heightAnchor constraintEqualToConstant:0.0];
  hc.active = YES;
  NSLayoutConstraint *bc = [box.bottomAnchor constraintEqualToAnchor:content.bottomAnchor];
  bc.active = NO;

  box.contentView = content;
  box.heightConstraint = hc;
  box.bottomConstraint = bc;
  return SPLPutHandle(box);
}

static void ApplyCollapseConstraints(SaplingCollapseView *box, double targetHeight) {
  if (targetHeight >= 0.0) {
    box.bottomConstraint.active = NO;
    box.heightConstraint.constant = targetHeight;
    box.heightConstraint.active = YES;
  } else {
    box.heightConstraint.active = NO;
    box.bottomConstraint.active = YES;
  }
}

static void AnimateCollapseHide(SaplingCollapseView *box, BOOL reduceMotion) {
  uint64_t token = ++box.animToken;
  box.logicalExpanded = NO;
  objc_setAssociatedObject(box, kSaplingClosingKey, @YES, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  if (reduceMotion) {
    [NSAnimationContext
        runAnimationGroup:^(NSAnimationContext *ctx) {
          ctx.duration = kSaplingMotionSlowExit;
          ctx.timingFunction = SPLEaseExit();
          box.contentView.animator.alphaValue = 0.0;
        }
        completionHandler:^{
          if (box.animToken == token && !box.logicalExpanded) {
            box.bottomConstraint.active = NO;
            box.heightConstraint.constant = 0.0;
            box.heightConstraint.active = YES;
            box.hidden = YES;
            box.contentView.alphaValue = 1.0;
            objc_setAssociatedObject(box, kSaplingClosingKey, nil,
                                     OBJC_ASSOCIATION_RETAIN_NONATOMIC);
          }
        }];
    return;
  }
  CGFloat curH = NSHeight(box.bounds);
  box.bottomConstraint.active = NO;
  box.heightConstraint.constant = curH;
  box.heightConstraint.active = YES;
  [box.superview layoutSubtreeIfNeeded];

  [NSAnimationContext
      runAnimationGroup:^(NSAnimationContext *ctx) {
        ctx.duration = 0.10;
        ctx.timingFunction = SPLEaseExit();
        box.contentView.animator.alphaValue = 0.0;
      }
      completionHandler:nil];
  [NSAnimationContext
      runAnimationGroup:^(NSAnimationContext *ctx) {
        ctx.duration = kSaplingMotionSlowExit;
        ctx.timingFunction = SPLEaseExit();
        ctx.allowsImplicitAnimation = YES;
        box.heightConstraint.animator.constant = 0.0;
      }
      completionHandler:^{
        if (box.animToken == token && !box.logicalExpanded) {
          box.hidden = YES;
          box.contentView.alphaValue = 1.0;
          objc_setAssociatedObject(box, kSaplingClosingKey, nil, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
        }
      }];
}

static void AnimateCollapseExpand(SaplingCollapseView *box, double targetHeight,
                                  BOOL reduceMotion) {
  uint64_t token = ++box.animToken;
  box.logicalExpanded = YES;
  objc_setAssociatedObject(box, kSaplingClosingKey, nil, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  CGFloat h = 0.0;
  if (targetHeight >= 0.0) {
    h = targetHeight;
  } else {
    [box.contentView layoutSubtreeIfNeeded];
    h = fmax(0.0, box.contentView.fittingSize.height);
  }
  if (reduceMotion) {
    box.hidden = NO;
    ApplyCollapseConstraints(box, targetHeight >= 0.0 ? h : -1.0);
    box.contentView.alphaValue = 0.0;
    [NSAnimationContext
        runAnimationGroup:^(NSAnimationContext *ctx) {
          ctx.duration = kSaplingMotionModerate;
          ctx.timingFunction = SPLEaseEnter();
          box.contentView.animator.alphaValue = 1.0;
        }
        completionHandler:^{
          if (box.animToken == token && box.logicalExpanded) {
            box.contentView.alphaValue = 1.0;
          }
        }];
    return;
  }

  CGFloat startH = box.hidden ? 0.0 : NSHeight(box.bounds);
  box.bottomConstraint.active = NO;
  box.heightConstraint.constant = startH;
  box.heightConstraint.active = YES;
  box.hidden = NO;
  box.contentView.alphaValue = 0.0;
  [box.superview layoutSubtreeIfNeeded];

  if (box.contentView.layer != nil) {
    CATransform3D fromT =
        CATransform3DMakeTranslation(0.0, SPLSuperviewDy(box.contentView, -4.0), 0.0);
    CASpringAnimation *slide = SPLSpringAnimation(
        @"transform", [NSValue valueWithCATransform3D:fromT],
        [NSValue valueWithCATransform3D:CATransform3DIdentity], kSaplingMotionModerate, 0.0);
    [box.contentView.layer removeAnimationForKey:@"saplingCollapseSlide"];
    [box.contentView.layer addAnimation:slide forKey:@"saplingCollapseSlide"];
    box.contentView.layer.transform = CATransform3DIdentity;
  }
  [NSAnimationContext
      runAnimationGroup:^(NSAnimationContext *ctx) {
        ctx.duration = kSaplingMotionModerate;
        ctx.timingFunction = SPLEaseEnter();
        box.contentView.animator.alphaValue = 1.0;
      }
      completionHandler:nil];
  [NSAnimationContext
      runAnimationGroup:^(NSAnimationContext *ctx) {
        ctx.duration = kSaplingMotionSlow;
        ctx.timingFunction = SPLEaseEnter();
        ctx.allowsImplicitAnimation = YES;
        box.heightConstraint.animator.constant = h;
      }
      completionHandler:^{
        if (box.animToken == token && box.logicalExpanded && targetHeight < 0.0) {
          box.heightConstraint.active = NO;
          box.bottomConstraint.active = YES;
        }
      }];
}

void SPLCollapseSetState(int64_t handle, bool expanded, double targetHeight) {
  id obj = SPLGetHandle(handle);
  if (![obj isKindOfClass:[SaplingCollapseView class]]) {
    return;
  }
  SaplingCollapseView *box = (SaplingCollapseView *)obj;
  BOOL exp = expanded ? YES : NO;

  if (!box.hasInitialized || !SPLViewEffectivelyVisible(box.superview)) {
    box.hasInitialized = YES;
    box.logicalExpanded = exp;
    box.animToken++;
    objc_setAssociatedObject(box, kSaplingClosingKey, nil, OBJC_ASSOCIATION_RETAIN_NONATOMIC);
    if (exp) {
      box.hidden = NO;
      box.contentView.alphaValue = 1.0;
      if (box.contentView.layer != nil) {
        [box.contentView.layer removeAnimationForKey:@"saplingCollapseSlide"];
        box.contentView.layer.transform = CATransform3DIdentity;
      }
      ApplyCollapseConstraints(box, targetHeight);
    } else {
      box.bottomConstraint.active = NO;
      box.heightConstraint.constant = 0.0;
      box.heightConstraint.active = YES;
      box.hidden = YES;
      box.contentView.alphaValue = 1.0;
    }
    return;
  }

  BOOL reduceMotion = SPLReduceMotion();
  if (!exp) {
    if (box.logicalExpanded) {
      AnimateCollapseHide(box, reduceMotion);
    }
    return;
  }
  if (!box.logicalExpanded) {
    AnimateCollapseExpand(box, targetHeight, reduceMotion);
    return;
  }
  if (targetHeight < 0.0) {
    if (!box.bottomConstraint.active) {
      box.heightConstraint.active = NO;
      box.bottomConstraint.active = YES;
    }
    return;
  }

  CGFloat curConst =
      box.bottomConstraint.active ? NSHeight(box.bounds) : box.heightConstraint.constant;
  if (fabs(curConst - targetHeight) <= 0.5 && box.heightConstraint.active) {
    return;
  }
  if (box.bottomConstraint.active) {
    box.bottomConstraint.active = NO;
    box.heightConstraint.constant = curConst;
    box.heightConstraint.active = YES;
    [box.superview layoutSubtreeIfNeeded];
  }
  if (reduceMotion) {
    box.heightConstraint.constant = targetHeight;
    return;
  }
  BOOL growing = targetHeight > curConst;
  [NSAnimationContext
      runAnimationGroup:^(NSAnimationContext *ctx) {
        ctx.duration = growing ? kSaplingMotionSlow : kSaplingMotionSlowExit;
        ctx.timingFunction = growing ? SPLEaseEnter() : SPLEaseExit();
        ctx.allowsImplicitAnimation = YES;
        box.heightConstraint.animator.constant = targetHeight;
      }
      completionHandler:nil];
}
