//
//  SuaraBridge.m
//  Suara
//

#import "SuaraBridge.h"
#import "KeyboardSupport.h"
#import "Logger.h"
#import "suara.h"

static NSString *const kMicManualKey = @"suara.micStartsByHand";
static const short kVirtualKeyF1 = 0x70;
enum { kMaxMonitors = 12 };     // Sunshine's shortcuts stop at F13; so does the keyboard

@implementation SuaraBridge {
    __weak UIViewController *_owner;
    NSString *_host;
    NSString *_name;
    NSString *_codeKey;
    NSString *_declinedKey;
    SuaraLink *_link;           // guarded by self: the microphone's queue uses it too
    NSTimer *_timer;
    uint32_t _revision;
    uint32_t _state;            // SUARA_LOOKING to SUARA_READY, as last polled
    NSString *_trouble;         // the PC's own words, in SUARA_TROUBLE
    BOOL _asked;                // for the pairing code, since the link was started
    BOOL _typedNow;             // the code in use was typed during this stream
    __weak UIAlertController *_explanation;
    NSInteger _chosen;          // the monitor last switched to from here; -1 when not known
}

+ (BOOL)micStartsWithStream {
    return ![[NSUserDefaults standardUserDefaults] boolForKey:kMicManualKey];
}

+ (void)setMicStartsWithStream:(BOOL)on {
    [[NSUserDefaults standardUserDefaults] setBool:!on forKey:kMicManualKey];
}

- (instancetype)initWithOwner:(UIViewController *)owner host:(NSString *)host hostId:(NSString *)hostId name:(NSString *)name {
    self = [super init];
    _owner = owner;
    _host = [host copy];
    _name = [name copy] ?: @"your PC";
    _codeKey = [@"suara.code." stringByAppendingString:hostId];
    _declinedKey = [@"suara.declined." stringByAppendingString:hostId];
    _chosen = -1;

    _monitorButton = [UIButton buttonWithType:UIButtonTypeCustom];
    CGFloat size = 52;
    _monitorButton.bounds = CGRectMake(0, 0, size, size);
    _monitorButton.layer.cornerRadius = size / 2;
    _monitorButton.layer.borderColor = [UIColor colorWithWhite:1 alpha:0.35].CGColor;
    _monitorButton.layer.borderWidth = 1;
    _monitorButton.backgroundColor = [UIColor colorWithWhite:0 alpha:0.55];
    _monitorButton.tintColor = [UIColor whiteColor];
    UIImageSymbolConfiguration *shape = [UIImageSymbolConfiguration configurationWithPointSize:20 weight:UIImageSymbolWeightSemibold];
    [_monitorButton setImage:[UIImage systemImageNamed:@"display.2" withConfiguration:shape] forState:UIControlStateNormal];
    _monitorButton.accessibilityLabel = @"Switch monitor";
    _monitorButton.showsMenuAsPrimaryAction = YES;
    _monitorButton.hidden = YES;
    return self;
}

- (void)dealloc {
    [_timer invalidate];
    suara_stop(_link);
}

- (NSString *)code {
    return [[NSUserDefaults standardUserDefaults] stringForKey:_codeKey];
}

- (void)start {
    NSString *code = self.code;
    @synchronized (self) {
        if (_link != NULL) return;
        // With no code yet it finds out whether Suara is open on the PC, and poll asks for the code
        _link = suara_start(_host.UTF8String, SUARA_PORT, code.UTF8String, UIDevice.currentDevice.name.UTF8String);
    }
    Log(LOG_I, @"Suara: looking for the PC at %@ (%@)", _host, code != nil ? @"paired before" : @"not paired yet");
    __weak SuaraBridge *weakSelf = self;
    _timer = [NSTimer timerWithTimeInterval:0.5 repeats:YES block:^(NSTimer *t) {
        [weakSelf poll];
    }];
    [[NSRunLoop mainRunLoop] addTimer:_timer forMode:NSRunLoopCommonModes];
}

- (void)stop {
    [_timer invalidate];
    _timer = nil;
    @synchronized (self) {
        suara_stop(_link);
        _link = NULL;
    }
    _revision = 0;
    _state = SUARA_LOOKING;
    _asked = NO;
    _monitorButton.hidden = YES;
}

- (void)pushPCM:(const int16_t *)pcm count:(NSUInteger)count {
    @synchronized (self) {
        suara_push(_link, pcm, count);
    }
}

- (void)poll {
    uint32_t revision, state;
    char trouble[256];
    @synchronized (self) {
        revision = suara_revision(_link);
        state = suara_state(_link);
        suara_trouble(_link, trouble, sizeof(trouble));
    }
    BOOL news = revision != _revision;
    if (news) {
        _revision = revision;
        _trouble = [NSString stringWithUTF8String:trouble] ?: @"";
        if (state != _state) {
            _state = state;
            Log(LOG_I, @"Suara: %@", [self stateInWords]);
            [_explanation dismissViewControllerAnimated:YES completion:nil];    // no longer true
        }
    }
    // Again at the next poll while another dialog is up
    if (_state == SUARA_OTHER_CODE && !_asked && ![[NSUserDefaults standardUserDefaults] boolForKey:_declinedKey]
        && [UIApplication sharedApplication].applicationState == UIApplicationStateActive) {
        [self askForCode];
    }
    if (news) {
        [self rebuildMonitors];
        if (self.changed) self.changed();
    }
}

#pragma mark - How it stands

- (BOOL)ready {
    return _state == SUARA_READY;
}

- (BOOL)linked {
    return _state >= SUARA_TROUBLE;
}

/// For the log.
- (NSString *)stateInWords {
    switch (_state) {
        case SUARA_NO_ANSWER: return @"no answer from the PC";
        case SUARA_OTHER_CODE: return @"the PC is there, with another pairing code";
        case SUARA_TROUBLE: return [@"connected, but the PC cannot use the microphone: " stringByAppendingString:_trouble];
        case SUARA_READY: return @"the PC is ready for the microphone";
        default: return @"looking for the PC";
    }
}

- (NSString *)missing {
    switch (_state) {
        case SUARA_NO_ANSWER: return @"Suara isn't answering on your PC, so it can't hear this iPad. Tap the microphone for help.";
        case SUARA_OTHER_CODE: return @"Your PC needs its pairing code to hear this iPad. Tap the microphone to type it.";
        case SUARA_TROUBLE: return _trouble;
        default: return nil;
    }
}

- (void)explainWithButton:(NSString *)title action:(void (^)(void))action {
    if (_state == SUARA_OTHER_CODE) {
        [self askForCode];
        return;
    }
    UIViewController *owner = _owner;
    if (owner == nil || owner.presentedViewController != nil) return;
    BOOL trouble = _state == SUARA_TROUBLE;
    NSString *message = trouble ? _trouble : [NSString stringWithFormat:
        @"The microphone needs Suara open on the PC you are streaming from, %@.\n\n"
        @"1. On that PC, open Suara.exe and leave it open.\n"
        @"2. If Windows Firewall comes up there, let the iPad in.\n\n"
        @"This iPad keeps looking, and the microphone goes on by itself.", _name];
    UIAlertController *say =
        [UIAlertController alertControllerWithTitle:trouble ? @"Your PC can't hear this iPad yet" : @"Suara isn't answering on your PC"
                                            message:message preferredStyle:UIAlertControllerStyleAlert];
    if (title != nil) {
        [say addAction:[UIAlertAction actionWithTitle:title style:UIAlertActionStyleDefault handler:^(UIAlertAction *a) {
            action();
        }]];
    }
    [say addAction:[UIAlertAction actionWithTitle:@"OK" style:UIAlertActionStyleCancel handler:nil]];
    [owner presentViewController:say animated:YES completion:nil];
    _explanation = say;
}

#pragma mark - Monitors

- (void)rebuildMonitors {
    SuaraMonitor m[kMaxMonitors];
    size_t n;
    @synchronized (self) {
        n = MIN(suara_monitors(_link, m, kMaxMonitors), (size_t)kMaxMonitors);
    }
    // Kept while the link is briefly down: Sunshine does the switching, and it is still there.
    _monitorButton.hidden = n < 2;
    __weak SuaraBridge *weakSelf = self;
    NSMutableArray<UIAction *> *items = [NSMutableArray array];
    for (size_t i = 0; i < n; i++) {
        uint8_t index = m[i].index;
        NSString *name = [NSString stringWithUTF8String:m[i].name] ?: @"Monitor";
        NSString *title = [NSString stringWithFormat:@"%d. %@ (%u × %u)%@", index + 1, name, m[i].width, m[i].height,
                           m[i].primary ? @", main" : @""];
        UIAction *a = [UIAction actionWithTitle:title image:[UIImage systemImageNamed:@"display"] identifier:nil
                                        handler:^(__kindof UIAction *sender) {
            [weakSelf switchTo:index];
        }];
        a.state = _chosen == index ? UIMenuElementStateOn : UIMenuElementStateOff;
        [items addObject:a];
    }
    _monitorButton.menu = [UIMenu menuWithTitle:@"Show monitor" children:items];
}

/// Sunshine's own shortcut: Ctrl+Alt+Shift+F1 is its first monitor, F2 its second.
- (void)switchTo:(uint8_t)index {
    Log(LOG_I, @"Suara: switching to monitor %d", index + 1);
    [KeyboardSupport sendChordWithVirtualKey:kVirtualKeyF1 + index
                               modifierFlags:UIKeyModifierControl | UIKeyModifierAlternate | UIKeyModifierShift];
    _chosen = index;
    [self rebuildMonitors];
}

#pragma mark - Pairing

- (void)askForCode {
    [self askForCode:self.code == nil
        ? @"Suara is open on your PC. Type the pairing code it shows there, and your PC can hear this iPad."
        : _typedNow ? @"That isn't the code your PC shows. Check it and type it again."
                    : @"Suara on your PC has a new pairing code. Type the one it shows there."];
}

- (void)askForCode:(NSString *)message {
    UIViewController *owner = _owner;
    if (owner == nil || owner.presentedViewController != nil) return;
    _asked = YES;
    NSString *before = _typedNow ? self.code : nil;
    UIAlertController *ask = [UIAlertController alertControllerWithTitle:@"Pair with your PC" message:message
                                                          preferredStyle:UIAlertControllerStyleAlert];
    [ask addTextFieldWithConfigurationHandler:^(UITextField *f) {
        f.placeholder = @"ABCD-EFGH-JKMN-PQRS";
        f.text = before;
        f.autocapitalizationType = UITextAutocapitalizationTypeAllCharacters;
        f.autocorrectionType = UITextAutocorrectionTypeNo;
        f.spellCheckingType = UITextSpellCheckingTypeNo;
    }];
    __weak SuaraBridge *weakSelf = self;
    __weak UIAlertController *weakAsk = ask;
    [ask addAction:[UIAlertAction actionWithTitle:@"Not Now" style:UIAlertActionStyleCancel handler:^(UIAlertAction *a) {
        SuaraBridge *me = weakSelf;
        if (me != nil) [[NSUserDefaults standardUserDefaults] setBool:YES forKey:me->_declinedKey];
    }]];
    UIAlertAction *pair = [UIAlertAction actionWithTitle:@"Pair" style:UIAlertActionStyleDefault handler:^(UIAlertAction *a) {
        SuaraBridge *me = weakSelf;
        if (me == nil) return;
        NSString *typed = weakAsk.textFields.firstObject.text ?: @"";
        if (!suara_code_ok(typed.UTF8String)) {
            // after this dialog has gone
            dispatch_async(dispatch_get_main_queue(), ^{
                [weakSelf askForCode:@"That code isn't complete. It has 16 letters and numbers, shown in Suara on the PC."];
            });
            return;
        }
        [[NSUserDefaults standardUserDefaults] setObject:typed forKey:me->_codeKey];
        [[NSUserDefaults standardUserDefaults] removeObjectForKey:me->_declinedKey];
        me->_typedNow = YES;
        [me stop];
        [me start];
        if (me.changed) me.changed();
    }];
    [ask addAction:pair];
    ask.preferredAction = pair;
    [owner presentViewController:ask animated:YES completion:nil];
}

@end
